//! Whether any file of an operation can be Git LFS's at all, asked once for all of them: in most repositories no rule names
//! `lfs`, and then nothing has to be asked for each file.
//!
//! The rules are all that the operation may follow: the `.gitattributes` of the index and of the folders on the disk, and the
//! files outside the tree; for picks also those of the commits picked. The filter's name anywhere in one of them, also in a
//! macro or a comment, is enough for a yes, and so is everything that can't be read.

use super::settings::FILTER;
use crate::Git;
use crate::native_patch::attributes::{IndexFallback, Sources};
use crate::native_write::checkout_guards;
use crate::native_write::sparse::for_each_entry;
use crate::object_id::Format;
use git2::{Oid, Repository};
use std::collections::BTreeSet;
use std::path::Path;

const RULES: &str = ".gitattributes";

/// More files of rules than this are not read here.
const MOST_FILES: usize = 64;

/// Whether a rule may name Git LFS for one of `paths`, files of the working folder. The index is the one on the disk; where its
/// rules do not count, as for new files, the answer can be a yes too many.
#[allow(dead_code)] // making a stash calls it
pub(crate) fn may_apply_here<'p>(git: &Git, repo: &Repository, paths: impl IntoIterator<Item = &'p str>) -> bool {
    let mut folders = folders();
    paths.into_iter().for_each(|path| add_folders(&mut folders, path));
    outside(git, repo).unwrap_or(true) || inside(repo).unwrap_or(true) || on_disk(repo, folders).unwrap_or(true)
}

/// The same for the files that commits bring which are picked onto the tree or commit `start`. `runs`: the commits, each piece
/// as the commit before it and its last one. Not seen: a `.gitattributes` that one commit of a piece brings and a later one
/// takes away again. The pick of a commit between them stops at that commit, as for any other file that can't be had.
pub(crate) fn may_apply_to_picks(git: &Git, repo: &Repository, start: Oid, runs: &[(Oid, Oid)]) -> bool {
    outside(git, repo).unwrap_or(true) || around(repo, start, runs).unwrap_or(true)
}

fn names_lfs(text: &[u8]) -> bool {
    text.windows(FILTER.len()).any(|word| word == FILTER.as_bytes())
}

fn is_rules(path: &[u8]) -> bool {
    path.strip_suffix(RULES.as_bytes()).is_some_and(|folder| folder.is_empty() || folder.ends_with(b"/"))
}

/// Whether the rules in `file` name it. None: it can't be read.
fn file_names_lfs(file: &Path) -> Option<bool> {
    match std::fs::metadata(file) {
        Err(error) if crate::not_there::is_absent(&error) => Some(false),
        Ok(found) if found.is_file() => Some(names_lfs(&crate::plain_file::read(file).ok()?)),
        _ => None,
    }
}

/// Whether one of the blobs names it. None: one can't be read, or there are too many.
fn any_names_lfs(repo: &Repository, blobs: BTreeSet<Oid>) -> Option<bool> {
    if blobs.len() > MOST_FILES {
        return None;
    }
    let odb = repo.odb().ok()?;
    for id in blobs {
        if names_lfs(odb.read(id).ok()?.data()) {
            return Some(true);
        }
    }
    Some(false)
}

/// The files outside the tree: the system's, the person's and the repository's own.
fn outside(git: &Git, repo: &Repository) -> Option<bool> {
    let locations = git.standard_attribute_locations().ok()?;
    let config = repo.config().ok()?.snapshot().ok()?;
    let info = Some(repo.commondir().join("info").join("attributes"));
    let top = repo.workdir()?.to_path_buf();
    let from = Sources::new(&config, locations.system, locations.xdg, info, top, IndexFallback::Use).ok()?;
    for file in [from.system, from.global, from.info].into_iter().flatten() {
        if file_names_lfs(&file)? {
            return Some(true);
        }
    }
    Some(false)
}

/// All rules of the index. None also for an index in two files, whose other half is not read here.
fn inside(repo: &Repository) -> Option<bool> {
    let mut blobs = BTreeSet::new();
    let data = match std::fs::read(repo.path().join("index")) {
        Ok(data) => data,
        Err(error) if crate::not_there::is_absent(&error) => return Some(false),
        Err(_) => return None,
    };
    let ids = Format::of(repo).ok()?;
    let end = data.len().checked_sub(ids.raw_len())?;
    let entries_end = for_each_entry(&data, end, ids.raw_len(), |entry| {
        if is_rules(entry.path) {
            blobs.insert(ids.id_of(entry.id)?);
        }
        Ok(())
    });
    let after = data.get(entries_end.ok()??..end)?;
    if after.windows(4).any(|word| word == b"link") {
        return None;
    }
    any_names_lfs(repo, blobs)
}

/// The rules that the commits change (what they were and what they become), and those of our side and on the disk in the
/// folders of what they change. (A pick reads those on the disk where our side has none.) No others count for these files.
fn around(repo: &Repository, start: Oid, runs: &[(Oid, Oid)]) -> Option<bool> {
    let mut blobs = BTreeSet::new();
    let mut folders = folders();
    for (before, last) in runs {
        let tree = |id: Oid| repo.find_commit(id).ok()?.tree().ok();
        for change in checkout_guards::changes(repo, Some(&tree(*before)?), &tree(*last)?).ok()? {
            if is_rules(change.path.as_bytes()) {
                blobs.extend([change.old, change.new].into_iter().flatten().map(|(id, _)| id));
            }
            add_folders(&mut folders, &change.path);
        }
    }
    let ours = repo.find_object(start, None).ok()?.peel_to_tree().ok()?;
    for folder in &folders {
        match ours.get_path(&Path::new(folder).join(RULES)) {
            Ok(entry) => drop(blobs.insert(entry.id())),
            Err(error) if error.code() == git2::ErrorCode::NotFound => {}
            Err(_) => return None,
        }
    }
    if on_disk(repo, folders)? { Some(true) } else { any_names_lfs(repo, blobs) }
}

/// The folders whose rules count: the top is always one.
fn folders() -> BTreeSet<String> {
    BTreeSet::from([String::new()])
}

fn add_folders(folders: &mut BTreeSet<String>, mut path: &str) {
    while let Some((folder, _)) = path.rsplit_once('/') {
        if folders.contains(folder) {
            break;
        }
        folders.insert(folder.to_string());
        path = folder;
    }
}

fn on_disk(repo: &Repository, folders: BTreeSet<String>) -> Option<bool> {
    let top = repo.workdir()?;
    for folder in folders {
        if file_names_lfs(&top.join(folder).join(RULES))? {
            return Some(true);
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_rules_count() {
        assert!(is_rules(b".gitattributes") && is_rules(b"a/b/.gitattributes"));
        assert!(!is_rules(b"x.gitattributes") && !is_rules(b"a/.gitattributes/x") && !is_rules(b".gitattributes2"));
        assert!(names_lfs(b"[attr]large filter=lfs\n") && !names_lfs(b"* text=auto\n*.sln eol=crlf\n"));
    }

    /// Versions 2 and 4, a file of rules in a folder, and an index in two files (`link`), whose other half can't be told.
    #[test]
    fn the_index_is_read_in_each_of_its_forms() {
        let top = std::env::temp_dir().join(format!("sgd-rules-ahead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let repo = Repository::init(&top).unwrap();
        assert_eq!(inside(&repo), Some(false), "no index yet");
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(top.join(path).parent().unwrap()).unwrap();
            std::fs::write(top.join(path), text).unwrap();
        };
        let stage = |version: u32, paths: &[&str]| {
            let mut index = repo.index().unwrap();
            index.clear().unwrap();
            index.set_version(version).unwrap();
            paths.iter().for_each(|path| index.add_path(Path::new(path)).unwrap());
            index.write().unwrap();
        };
        write(".gitattributes", "* text=auto\n");
        write("a/.gitattributes", "*.bin filter=lfs\n");
        write("a/lfs.txt", "filter=lfs\n");
        for version in [2, 4] {
            stage(version, &[".gitattributes", "a/lfs.txt"]);
            assert_eq!(inside(&repo), Some(false), "version {version}");
            stage(version, &[".gitattributes", "a/.gitattributes", "a/lfs.txt"]);
            assert_eq!(inside(&repo), Some(true), "version {version}");
        }
        stage(2, &[".gitattributes"]);
        let file = repo.path().join("index");
        let mut data = std::fs::read(&file).unwrap();
        let end = data.len() - 20;
        data.splice(end..end, *b"link\0\0\0\0");
        std::fs::write(&file, &data).unwrap();
        assert_eq!(inside(&repo), None);
        std::fs::write(&file, &data[..40]).unwrap();
        assert_eq!(inside(&repo), None, "cut off");

        let disk = |paths: &[&str]| {
            let mut found = folders();
            paths.iter().for_each(|path| add_folders(&mut found, path));
            on_disk(&repo, found)
        };
        assert_eq!((disk(&["x.bin", "b/x.bin"]), disk(&["a/c/d/x.bin"])), (Some(false), Some(true)));
        std::fs::create_dir_all(top.join("b/.gitattributes")).unwrap();
        assert_eq!(disk(&["b/x.bin"]), None, "it can't be read");
        let _ = std::fs::remove_dir_all(&top);
    }
}
