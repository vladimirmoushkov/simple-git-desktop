//! What the references of a repository are now, read once for a whole fetch, as Git's fetch does
//! (one walk over all references into a table). libgit2 looks a reference up by opening its file and then
//! searching `packed-refs`, which for thousands of references that are where they should be is most of a fetch.
//!
//! The answer is exactly libgit2's: only a name that surely has no loose file is answered from `packed-refs` here, any
//! other one is asked of libgit2. The loose names are listed before `packed-refs` is read, because `git pack-refs` writes
//! that file before it removes the loose ones. What this module does not understand (a link among the folders, a
//! `packed-refs` that is not as Git writes it, reftables) makes it ask libgit2 for every name.

use crate::network_packed as packed;
use crate::object_id::Format;
use crate::process::git_error;
use crate::ref_store::has_tables;
use anyhow::Result;
use git2::{Oid, ReferenceType, Repository};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(crate) struct Current<'a> {
    repo: &'a Repository,
    /// `None`: every name is asked of libgit2.
    listed: Option<Listed>,
}

struct Listed {
    folds: bool,
    /// The names of the loose files, folded to small letters where the file system does not tell capitals apart.
    loose: HashSet<String>,
    packed: HashMap<String, Oid>,
    /// Every folder the names above are in, folded as `loose` is; made when it is asked for.
    folders: OnceCell<HashSet<String>>,
}

impl<'a> Current<'a> {
    /// An error when `packed-refs` is there and cannot be read: "no such reference" would let a branch be overwritten that
    /// must not be.
    pub fn read(repo: &'a Repository) -> Result<Current<'a>> {
        Ok(Current { repo, listed: list(repo)? })
    }

    pub fn has_tables(&self) -> bool {
        has_tables(self.repo.commondir())
    }

    /// The first reference with a name that no reference can have. Git fetches nothing while there is one, and names it. A file or
    /// folder that begins with a dot or ends with `.lock` is none of its references; a line of `packed-refs` with such a name
    /// is one. (`tests/native_offered_names.rs`)
    pub fn impossible(&self) -> Option<&str> {
        let listed = self.listed.as_ref()?;
        let ignored = |name: &str| name.split('/').any(|part| part.starts_with('.') || part.ends_with(".lock"));
        let loose = listed.loose.iter().map(String::as_str).filter(|name| !ignored(name));
        let names = loose.chain(listed.packed.keys().map(String::as_str));
        names.filter(|name| !git2::Reference::is_valid_name(name)).min()
    }

    /// The object the reference `name` leads to; `None` when there is no such reference. One that cannot be read is an error.
    pub fn id(&self, name: &str) -> Result<Option<Oid>> {
        match &self.listed {
            Some(listed) if listed.has_no_file(name) => Ok(listed.packed.get(name).copied()),
            _ => id_of(self.repo, name),
        }
    }

    /// Whether there is a reference `name`, wherever it leads.
    pub fn has(&self, name: &str) -> bool {
        match &self.listed {
            Some(listed) if listed.has_no_file(name) => listed.packed.contains_key(name),
            _ => self.repo.find_reference(name).is_ok(),
        }
    }

    /// What keeps a reference `name` from being written: a reference with the name of one of its folders, or, for a new one,
    /// references in a folder of its name. Git is stopped by those in `packed-refs` as well,
    /// where no file is in the way (`tests/native_fetch_unchanged.rs`). (Reftables: their own writer looks.)
    pub fn in_the_way(&self, name: &str) -> Result<Option<String>, git2::Error> {
        if self.has_tables() {
            return Ok(None);
        }
        let above = name.match_indices('/').skip(1).map(|(at, _)| &name[..at]).find(|folder| self.has(folder));
        if above.is_some() {
            return Ok(above.map(str::to_string));
        }
        let below = matches!(self.id(name), Ok(None))
            && match &self.listed {
                Some(listed) => {
                    let name = if listed.folds { name.to_lowercase() } else { name.to_string() };
                    listed.folders.get_or_init(|| listed.folders()).contains(&name)
                }
                None => self.repo.references_glob(&format!("{name}/*"))?.next().is_some(),
            };
        Ok(below.then(|| format!("{name}/")))
    }

    /// Whether the reference `name` is a symbolic one, wherever it leads.
    pub fn is_symbolic(&self, name: &str) -> bool {
        match &self.listed {
            // (`packed-refs` holds none)
            Some(listed) if listed.has_no_file(name) => false,
            _ => self.repo.find_reference(name).is_ok_and(|found| found.kind() == Some(ReferenceType::Symbolic)),
        }
    }
}

/// The first loose reference, by name, that Git's fetch calls a bad object: its file is empty or holds no id, or the object is
/// not there. (A symbolic one that leads nowhere is none, and one that leads to a missing object is.) What cannot be listed is
/// not judged here. (`tests/native_broken_loose.rs`) An error when another program holds one of the files: it may be a good one.
pub(crate) fn broken(repo: &Repository) -> Result<Option<String>> {
    let common = repo.commondir();
    let mut names = HashSet::new();
    if has_tables(common) || walk(&common.join("refs"), "refs", false, &mut names).is_none() {
        return Ok(None);
    }
    let mut names: Vec<String> = names.into_iter().filter(|name| git2::Reference::is_valid_name(name)).collect();
    names.sort_unstable();
    let (Ok(ids), Ok(odb)) = (Format::of(repo), repo.odb()) else { return Ok(None) };
    for name in names {
        let is_broken = match crate::held_file::read(common.join(&name)) {
            Ok(content) => leads_nowhere(repo, &odb, ids, &name, &content),
            // deleted or packed meanwhile: no loose one any more
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) if crate::native_patch::held_by_another(&error) => {
                return Err(held(&name, " Nothing was fetched."));
            }
            // (one that may not be read is a bad one for Git, too)
            Err(_) => true,
        };
        if is_broken {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// What a fetch, a pull or a push says of a reference whose file another program holds for good.
fn held(name: &str, also: &str) -> anyhow::Error {
    git_error(format!("fatal: {}.", crate::held_file::sentence(name, also)), 128)
}

/// Whether Git calls the reference `name` with this file a bad object.
fn leads_nowhere(repo: &Repository, odb: &git2::Odb<'_>, ids: Format, name: &str, content: &[u8]) -> bool {
    let id = if content.starts_with(b"ref:") {
        match repo.refname_to_id(name) {
            Ok(id) if !id.is_zero() => id,
            _ => return false,
        }
    } else {
        match id_in(content, ids) {
            Some(id) => id,
            None => return true,
        }
    };
    !odb.exists(id)
}

/// The id in the file of a reference, as Git reads it: at the start, and nothing or a blank after it.
fn id_in(content: &[u8], ids: Format) -> Option<Oid> {
    let (id, rest) = content.split_at_checked(ids.hex_len())?;
    if rest.first().is_some_and(|byte| !byte.is_ascii_whitespace()) {
        return None;
    }
    let id = ids.parse(&std::str::from_utf8(id).ok()?.to_ascii_lowercase()).ok()?;
    (!id.is_zero()).then_some(id)
}

/// Leaves out of `walk` what the tracking references of `remote` lead to. Those that lead to nothing that is here are passed
/// over, as Git's push does: libgit2 ends at the first.
pub(crate) fn hide_tracking(repo: &Repository, walk: &mut git2::Revwalk<'_>, remote: &str) -> Result<(), git2::Error> {
    let glob = format!("refs/remotes/{remote}/*");
    if walk.hide_glob(&glob).is_ok() {
        return Ok(());
    }
    // (what is not left out is looked at once more)
    for (name, _) in crate::ref_store::as_far_as_readable(repo, &format!("refs/remotes/{remote}/"))? {
        if let Some(id) = std::str::from_utf8(&name).ok().and_then(|name| repo.refname_to_id(name).ok())
            && repo.find_object(id, None).is_ok()
        {
            // (a reference to a tree or a file leaves out nothing)
            let _ = walk.hide(id);
        }
    }
    Ok(())
}

impl Listed {
    fn folders(&self) -> HashSet<String> {
        let mut folders = HashSet::new();
        let mut add = |name: &str| {
            for (at, _) in name.rmatch_indices('/') {
                // (what is above a folder that is there is there, too)
                if folders.contains(&name[..at]) {
                    break;
                }
                folders.insert(name[..at].to_string());
            }
        };
        self.loose.iter().for_each(|name| add(name));
        for name in self.packed.keys() {
            if self.folds { add(&name.to_lowercase()) } else { add(name) }
        }
        folders
    }

    fn has_no_file(&self, name: &str) -> bool {
        // (references each worktree has of its own are in another folder)
        let shared = name.starts_with("refs/")
            && !["refs/bisect/", "refs/worktree/", "refs/rewritten/"].iter().any(|own| name.starts_with(own));
        // such a file system may also spell a letter in more than one way
        let plain = !self.folds || name.is_ascii();
        shared
            && plain
            && !if self.folds { self.loose.contains(&name.to_lowercase()) } else { self.loose.contains(name) }
    }
}

/// The reference `name`, asked of libgit2; `None` only when there is none. One that is there and cannot be read is an error, as
/// for Git, whose fetch ends there: its file is empty, has no id or cannot be opened, or `packed-refs` cannot be read.
/// (`tests/native_unreadable_references.rs`)
pub(crate) fn found<'r>(repo: &'r Repository, name: &str) -> Result<Option<git2::Reference<'r>>> {
    asked(repo, name, || repo.find_reference(name))
}

/// What the reference `name` leads to, read as [`found`] does.
pub(crate) fn id_of(repo: &Repository, name: &str) -> Result<Option<Oid>> {
    asked(repo, name, || repo.refname_to_id(name))
}

/// The reference `name`, where one with a damaged file is none, as for Git when it switches to a branch, renames or deletes it.
/// One that is only in a `packed-refs` that cannot be read is not missing, and neither is one whose file another program holds:
/// it waits for both, and says which of them it is. (`tests/native_unreadable_references.rs`)
pub(crate) fn usable<'r>(repo: &'r Repository, name: &str) -> Result<Option<git2::Reference<'r>>> {
    let common = repo.commondir();
    let mut answer = repo.find_reference(name);
    if let Err(error) = &answer
        && !has_tables(common)
    {
        packed::can_be_read(common)?;
        if crate::native_write::is_locked(error) {
            let file = crate::held_file::read(common.join(name));
            if file.is_err_and(|error| crate::native_patch::held_by_another(&error)) {
                return Err(held(name, ""));
            }
            answer = repo.find_reference(name);
        }
    }
    Ok(answer.ok())
}

fn asked<T>(repo: &Repository, name: &str, ask: impl Fn() -> std::result::Result<T, git2::Error>) -> Result<Option<T>> {
    let common = repo.commondir();
    let file = common.join(name);
    let mut answer = ask();
    if answer.is_err() && !has_tables(common) {
        // (waits for a program that holds one of the files for a moment, as Windows allows; then once more)
        packed::can_be_read(common)?;
        if !file.is_dir() {
            match crate::held_file::read(&file) {
                Ok(_) => answer = ask(),
                Err(error) if crate::native_patch::held_by_another(&error) => return Err(held(name, "")),
                // (`packed-refs` was held, and is free)
                Err(_) if answer.as_ref().is_err_and(crate::native_write::is_locked) => answer = ask(),
                Err(_) => {}
            }
        }
    }
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        // (a folder is no reference)
        Err(_) if file.is_dir() => Ok(None),
        Err(error) => Err(git_error(
            format!("fatal: the reference {name} cannot be read: {}", crate::config_value::said(&error)),
            128,
        )),
    }
}

/// `None`: libgit2 has to be asked.
fn list(repo: &Repository) -> Result<Option<Listed>> {
    let common = repo.commondir();
    if has_tables(common) {
        return Ok(None);
    }
    let folds = crate::network_packed::ignores_case(repo) || cfg!(any(windows, target_os = "macos"));
    let mut loose = HashSet::new();
    if walk(&common.join("refs"), "refs", folds, &mut loose).is_none() {
        return Ok(None);
    }
    let bytes = packed::read_file(common)?.unwrap_or_default();
    let packed = Format::of(repo).ok().and_then(|ids| packed_ids(&bytes, ids));
    Ok(packed.map(|packed| Listed { folds, loose, packed, folders: OnceCell::new() }))
}

/// Adds the names of the files below `folder`. `None` when something is there that is neither a folder nor a file.
fn walk(folder: &Path, prefix: &str, folds: bool, loose: &mut HashSet<String>) -> Option<()> {
    // (a list and no call for each folder: names come from other people, and a stack is small)
    let mut left = vec![(folder.to_path_buf(), prefix.to_string())];
    while let Some((folder, prefix)) = left.pop() {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            // (somebody else removed the empty folder meanwhile)
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            // a name that is not text is no name anybody asks for here
            let Some(name) = entry.file_name().to_str().map(|name| format!("{prefix}/{name}")) else { continue };
            if kind.is_dir() {
                left.push((entry.path(), name));
            } else if kind.is_file() {
                loose.insert(if folds { name.to_lowercase() } else { name });
            } else {
                return None;
            }
        }
    }
    Some(())
}

/// The references in the text of `packed-refs`. `None` when a line is not as Git writes it.
fn packed_ids(bytes: &[u8], ids: Format) -> Option<HashMap<String, Oid>> {
    let mut found = HashMap::with_capacity(bytes.len() / (ids.hex_len() + 24));
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        return None;
    }
    for line in bytes.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        if matches!(line[0], b'#' | b'^') {
            continue;
        }
        let (id, name) = line.split_at_checked(ids.hex_len())?;
        let name = name.strip_prefix(b" ")?;
        if name.ends_with(b"\r") {
            return None;
        }
        let id = ids.parse(std::str::from_utf8(id).ok()?).ok()?;
        // (a name that is not text: as above)
        if let Ok(name) = std::str::from_utf8(name)
            && found.insert(name.to_string(), id).is_some()
        {
            return None;
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name is answered as libgit2 answers it, and from the list where that is the point.
    #[test]
    fn a_reference_is_what_libgit2_says_it_is() {
        let root = std::env::temp_dir().join(format!("simplegit-current-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&root).unwrap();
        let common = repo.commondir().to_path_buf();
        let (a, b) = (repo.blob(b"a").unwrap(), repo.blob(b"b").unwrap());
        let loose = |name: &str, text: String| {
            let path = common.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let names = [
            "refs/remotes/o/packed",
            "refs/remotes/o/both",
            "refs/remotes/o/broken",
            "refs/remotes/o/loose",
            "refs/remotes/o/HEAD",
            "refs/remotes/o/nowhere",
            "refs/remotes/o/missing",
            "refs/remotes/o",
            "refs/remotes/o/packed/below",
            "refs/remotes/o/PACKED",
            "refs/remotes/o/caf\u{e9}",
            "refs/tags/v1",
            "refs/bisect/bad",
            "HEAD",
        ];
        loose("refs/remotes/o/both", format!("{b}\n"));
        loose("refs/remotes/o/broken", "no id\n".into());
        loose("refs/remotes/o/loose", format!("{b}\n"));
        loose("refs/remotes/o/HEAD", "ref: refs/remotes/o/packed\n".into());
        loose("refs/remotes/o/nowhere", "ref: refs/remotes/o/gone\n".into());
        loose("refs/bisect/bad", format!("{b}\n"));
        let mut lines: Vec<String> = ["both", "broken", "caf\u{e9}", "packed"]
            .iter()
            .map(|name| format!("{a} refs/remotes/o/{name}\n"))
            .chain([format!("{a} refs/tags/v1\n^{b}\n")])
            .collect();
        lines.insert(0, "# pack-refs with: peeled fully-peeled sorted \n".into());
        let text = lines.concat();
        let same = |what: &str, listed: bool| {
            // (another handle: libgit2 keeps `packed-refs` in memory)
            let repo = Repository::open(&root).unwrap();
            let current = Current::read(&repo).unwrap();
            assert_eq!(current.listed.is_some(), listed, "{what}");
            for name in names {
                assert_eq!(current.id(name).ok().flatten(), repo.refname_to_id(name).ok(), "{what}: {name}");
                assert_eq!(current.id(name).is_err(), name == "refs/remotes/o/broken", "{what}: {name}");
                assert_eq!(current.has(name), repo.find_reference(name).is_ok(), "{what}: {name}");
                let symbolic = ["refs/remotes/o/HEAD", "refs/remotes/o/nowhere", "HEAD"].contains(&name);
                assert_eq!(current.is_symbolic(name), symbolic, "{what}: {name}");
            }
            current.id("refs/remotes/o/packed").unwrap()
        };
        assert_eq!(same("no packed-refs", true), None);
        std::fs::write(common.join("packed-refs"), &text).unwrap();
        assert_eq!(same("as Git writes it", true), Some(a));
        std::fs::write(common.join("packed-refs"), text.replace('\n', "\r\n")).unwrap();
        same("other line breaks", false);
        std::fs::write(common.join("packed-refs"), format!("{text}nothing Git knows\n")).unwrap();
        same("a line that is no reference", false);
        std::fs::write(common.join("packed-refs"), &text).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(common.join("refs/remotes/o"), common.join("refs/remotes/link")).unwrap();
            assert_eq!(same("a link among the folders", false), Some(a));
            assert_eq!(Current::read(&repo).unwrap().id("refs/remotes/link/loose").unwrap(), Some(b));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
