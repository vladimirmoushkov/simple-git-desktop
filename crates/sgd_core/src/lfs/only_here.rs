//! The files of Git LFS whose content is in the working folder and not in the repository's store. The status calls them
//! unchanged (they are what their pointer names), and so do Git and git-lfs; but with the folder their content goes.

use super::pointer::{self, Pointer};
use crate::model::RepositoryLocation;
use crate::native_write::Objects;
use crate::native_write::worktree_writer::parallel_beside;
use git2::{Index, ObjectType, Odb, Oid, Repository};
use std::cell::{Cell, OnceCell};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;
use std::thread::{Scope, ScopedJoinHandle};

/// A file of the index whose blob is a pointer.
pub(crate) struct Entry {
    path: Vec<u8>,
    text: Vec<u8>,
    pointer: Pointer,
}

/// The working folder of a repository.
#[derive(Clone, Copy)]
pub(crate) struct Folder<'a> {
    path: &'a Path,
    /// Its Git folder, when the working folder is not where that one says.
    git_directory: Option<&'a Path>,
}

impl<'a> Folder<'a> {
    pub(crate) fn at(path: &'a Path) -> Folder<'a> {
        Folder { path, git_directory: None }
    }

    /// `path` was moved, so its `.git` file may lead nowhere.
    pub(crate) fn set_aside(path: &'a Path, git_directory: &'a Path) -> Folder<'a> {
        Folder { path, git_directory: Some(git_directory) }
    }

    fn open(self) -> Result<Repository, git2::Error> {
        match self.git_directory {
            Some(git_directory) => crate::native::open_without_folder(git_directory),
            None => Repository::open(self.path),
        }
    }
}

/// A look that is made on another thread. Err: why it could not be.
pub(crate) struct Looking<'scope, 'a, T> {
    look: &'a (dyn Fn() -> Result<T, String> + Sync),
    thread: Cell<Option<ScopedJoinHandle<'scope, Result<T, String>>>>,
    found: OnceCell<Result<T, String>>,
}

impl<'scope, 'a: 'scope, T: Send + 'scope> Looking<'scope, 'a, T> {
    pub(crate) fn begin(
        scope: &'scope Scope<'scope, '_>,
        look: &'a (dyn Fn() -> Result<T, String> + Sync),
    ) -> Looking<'scope, 'a, T> {
        // (without a thread to be had the look is made when it is asked for)
        let thread = std::thread::Builder::new().spawn_scoped(scope, look).ok();
        Looking { look, thread: Cell::new(thread), found: OnceCell::new() }
    }

    /// Waits for the end of the look.
    pub(crate) fn found(&self) -> &Result<T, String> {
        self.found.get_or_init(|| match self.thread.take() {
            Some(thread) => thread.join().unwrap_or_else(|_| Err("the look at its files stopped".to_string())),
            None => (self.look)(),
        })
    }

    pub(crate) fn end(self) -> Result<T, String> {
        self.found();
        self.found.into_inner().expect("just made")
    }
}

/// `work`, and the files of `folder` whose blobs are pointers, looked for at the same time on another thread.
pub(crate) fn beside<T>(folder: Folder<'_>, work: impl FnOnce() -> T) -> (T, Result<Vec<Entry>, String>) {
    let look = || {
        let git = |error: git2::Error| error.message().to_string();
        let repo = folder.open().map_err(git)?;
        let (objects, files) = (Objects::of(&repo), tracked(&repo.index().map_err(git)?));
        let is_there = |path: &[u8]| {
            let file = crate::paths::from_bytes(path).map(|path| std::fs::symlink_metadata(folder.path.join(path)));
            !matches!(file, Some(Err(error)) if crate::not_there::is_absent(&error))
        };
        ask(&objects, &files)?.of_those_there(&objects, is_there)
    };
    std::thread::scope(|scope| {
        let looking = Looking::begin(scope, &look);
        let done = work();
        (done, looking.end())
    })
}

/// A file of an index.
pub(crate) struct Tracked {
    path: Vec<u8>,
    blob: Oid,
    /// It is marked as outside a sparse checkout (skip-worktree), so it is hardly there.
    left_out: bool,
}

/// The files of an index, no links and no submodules.
pub(crate) fn tracked(index: &Index) -> Vec<Tracked> {
    let files = index.iter().filter(|entry| entry.mode & 0o170000 == 0o100000);
    let file = |entry: git2::IndexEntry| Tracked {
        left_out: entry.flags_extended & 0x4000 != 0,
        path: entry.path,
        blob: entry.id,
    };
    files.map(file).collect()
}

enum Answer {
    NotAsked,
    Pointer(Entry),
    Other,
    Failed(String),
}

/// What is known of the blobs of `files`.
pub(crate) struct Blobs<'a> {
    files: &'a [Tracked],
    answers: Vec<Answer>,
}

/// Asks for the blob of each of `files`, but not for those that are left out: in a partial clone most of these are not here, and
/// each is looked for twice then.
///
/// Every other blob is looked at, whatever the attributes say: a file stays unchanged when the rule that made its pointer is
/// gone (`git status` compares its stat only), and the index has the size of the file, not of the blob. And this is the only
/// look that finds a blob that is missing or damaged, whose last copy is then the file (test
/// `a_file_whose_blob_is_not_whole_does_not_go`): so not even a file that is what its blob was is passed over.
pub(crate) fn ask<'a>(objects: &Objects, files: &'a [Tracked]) -> Result<Blobs<'a>, String> {
    let open = || objects.open().map_err(|error| error.message().to_string());
    let look = |odb: &mut Result<Odb<'static>, String>, file: &Tracked| match odb {
        _ if file.left_out => Answer::NotAsked,
        Ok(odb) => answer(odb, file),
        Err(why) => Answer::Failed(why.clone()),
    };
    let answers: Option<Vec<Answer>> = parallel_beside(files, open, look).into_iter().collect();
    answers.map(|answers| Blobs { files, answers }).ok_or_else(|| "the look at its files stopped".to_string())
}

fn answer(odb: &Odb<'_>, file: &Tracked) -> Answer {
    let look = || -> Result<Option<Entry>, git2::Error> {
        let (size, kind) = odb.read_header(file.blob)?;
        if kind != ObjectType::Blob || !(pointer::SHORTEST..pointer::LIMIT).contains(&size) {
            return Ok(None);
        }
        let blob = odb.read(file.blob)?;
        let text = blob.data().to_vec();
        Ok(pointer::decode(&text).map(|pointer| Entry { path: file.path.clone(), text, pointer }))
    };
    match look() {
        Ok(Some(entry)) => Answer::Pointer(entry),
        Ok(None) => Answer::Other,
        Err(error) => Answer::Failed(error.message().to_string()),
    }
}

impl Blobs<'_> {
    /// The blobs of which it is not known that they are no pointers.
    pub(crate) fn may_be_pointers(&self) -> HashSet<Oid> {
        let unclear = self.files.iter().zip(&self.answers).filter(|(_, answer)| !matches!(answer, Answer::Other));
        unclear.map(|(file, _)| file.blob).collect()
    }

    /// The files whose blobs are pointers, when `is_there` says which files are there. One that was left out and is there all the
    /// same is asked for now. One that is not there loses nothing, so its blob may be missing.
    /// Err: why the blob of the first file that is there, in the order of the index, cannot be read.
    pub(crate) fn of_those_there(
        self,
        objects: &Objects,
        is_there: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<Entry>, String> {
        let odb = OnceCell::new();
        let mut found = Vec::new();
        for (file, known) in self.files.iter().zip(self.answers) {
            let known = match known {
                Answer::NotAsked if is_there(&file.path) => {
                    let odb: &Result<Odb<'static>, git2::Error> = odb.get_or_init(|| objects.open());
                    answer(odb.as_ref().map_err(|error| error.message().to_string())?, file)
                }
                known => known,
            };
            match known {
                Answer::Pointer(entry) => found.push(entry),
                Answer::Failed(why) if is_there(&file.path) => return Err(why),
                Answer::Failed(_) | Answer::NotAsked | Answer::Other => {}
            }
        }
        Ok(found)
    }
}

/// The paths of those of `pointers` whose content is only here, without those of `changed`. Each object is read whole:
/// one that is damaged is none, and one that is in `goes` is none either: that folder goes, with `folder` in it or being it.
/// With `compared` a file must also hold what its object does: its times can hide an edit. (Not told of a pointer with
/// extensions, whose object is what a program made of the file.)
/// Err: why it cannot be told.
pub(crate) fn only_here(
    location: &RepositoryLocation,
    folder: Folder<'_>,
    goes: &Path,
    pointers: Vec<Entry>,
    changed: &HashSet<&str>,
    compared: bool,
) -> Result<Vec<String>, String> {
    if pointers.is_empty() {
        return Ok(Vec::new());
    }
    let git = |error: git2::Error| error.message().to_string();
    let config = folder.open().and_then(|repo| repo.config()).map_err(git)?;
    // (set to anything, a value that cannot be read too)
    let elsewhere = !matches!(crate::config_value::bytes(&config, "lfs.storage"), Ok(None));
    let mut found = Vec::new();
    for Entry { path, text, pointer } in pointers {
        let shown = String::from_utf8_lossy(&path).into_owned();
        // (two names that are no text can be shown alike: such a file is rather counted twice than not at all)
        if std::str::from_utf8(&path).is_ok_and(|path| changed.contains(path)) {
            continue;
        }
        let path = crate::paths::from_bytes(&path).ok_or_else(|| format!("{shown} has a name that is not text"))?;
        let file = folder.path.join(path);
        if !holds_content(&file, &text, &pointer).map_err(|error| format!("{shown}: {error}"))? {
            continue;
        }
        if elsewhere {
            return Err(format!("lfs.storage is set, which is not followed here yet, and {shown} is a Git LFS file"));
        }
        let stored = is_stored(&location.common_directory, goes, &pointer)
            .map_err(|error| format!("the object of {shown}: {error}"))?;
        if !stored || compared && !pointer.extended && crate::native_lfs::sha256(&file, &|| false) != Some(pointer.oid)
        {
            found.push(shown);
        }
    }
    Ok(found)
}

/// Whether an unchanged file is the content, not its pointer (which is all that a clone without git-lfs writes; its line
/// ends can be others). An empty content is no loss. The size that the pointer names does not tell: it is the object's,
/// which an extension of git-lfs makes another one than the file's.
fn holds_content(file: &Path, blob: &[u8], pointer: &Pointer) -> std::io::Result<bool> {
    let size = match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Ok(false),
        Err(error) if crate::not_there::is_absent(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    if size == 0 {
        return Ok(false);
    }
    if size >= pointer::LIMIT as u64 {
        return Ok(true);
    }
    let bytes = std::fs::read(file)?;
    Ok(bytes != blob && pointer::decode(&bytes).as_ref() != Some(pointer))
}

/// Links are followed (a store may well be on another disk), but not into the folder that goes.
fn is_stored(common_directory: &Path, goes: &Path, pointer: &Pointer) -> std::io::Result<bool> {
    let oid = &pointer.oid;
    let object = common_directory.join("lfs").join("objects").join(&oid[..2]).join(&oid[2..4]).join(oid);
    match std::fs::metadata(&object) {
        Ok(meta) if meta.is_file() && meta.len() == pointer.size => {}
        Ok(_) => return Ok(false),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(false),
        Err(error) => return Err(error),
    }
    if std::fs::canonicalize(&object)?.starts_with(std::fs::canonicalize(goes)?) {
        return Ok(false);
    }
    match crate::native_lfs::sha256(&object, &|| false) {
        Some(found) => Ok(found == *oid),
        None => Err(std::io::Error::other("it could not be read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::worktree_writer::set_workers;

    /// Two threads, and more than one blob that is not there: the first in the order of the files is named. One that was left out
    /// is asked for when its file is there; of a file that is not there nobody wants to know.
    #[test]
    fn the_first_blob_that_is_missing_is_named_whichever_thread_is_faster() {
        let top = std::env::temp_dir().join(format!("sgd-only-here-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&top).unwrap();
        let text = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 6\n", "5".repeat(64));
        let mut files: Vec<Tracked> = Vec::new();
        for n in 0..400 {
            // (each fourth is a pointer, some of these are left out)
            let content = if n % 4 == 0 { text.clone() } else { format!("{n}\n") };
            let blob = repo.blob(content.as_bytes()).unwrap();
            files.push(Tracked { path: format!("f{n:03}").into_bytes(), blob, left_out: n % 20 == 0 });
        }
        let objects = Objects::of(&repo);
        let pointers = |files: &[Tracked], is_there: &dyn Fn(&[u8]) -> bool| {
            let found = ask(&objects, files)?.of_those_there(&objects, is_there)?;
            Ok::<_, String>(found.into_iter().map(|entry| String::from_utf8(entry.path).unwrap()).collect::<Vec<_>>())
        };
        let names = |step: usize| (0..400).step_by(step).map(|n| format!("f{n:03}"));
        for workers in [None, Some(1), Some(2)] {
            set_workers(workers);
            assert_eq!(pointers(&files, &|_| true).unwrap(), names(4).collect::<Vec<_>>(), "{workers:?}");
            let seen: Vec<String> = names(4).filter(|name| !names(20).any(|out| out == *name)).collect();
            assert_eq!(pointers(&files, &|_| false).unwrap(), seen, "{workers:?}, none is there");
            // (all pointers are one blob, and it is not known of those left out)
            assert_eq!(ask(&objects, &files).unwrap().may_be_pointers(), HashSet::from([files[0].blob]));
        }
        for gone in [399, 201, 99, 51] {
            let id = files[gone].blob.to_string();
            let file = top.join(".git/objects").join(&id[..2]).join(&id[2..]);
            let mut rights = std::fs::metadata(&file).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            rights.set_readonly(false);
            std::fs::set_permissions(&file, rights).unwrap();
            std::fs::remove_file(&file).unwrap();
            for left_out in [false, true] {
                files[gone].left_out = left_out;
                for (round, workers) in [Some(1), Some(2), Some(2), Some(2), None].into_iter().enumerate() {
                    set_workers(workers);
                    let case = format!("{gone}, left out {left_out}, round {round}");
                    let said = pointers(&files, &|_| true).expect_err("one is missing");
                    assert!(said.contains(&id), "{case}: {said}");
                    assert!(pointers(&files, &|_| false).is_ok(), "{case}: no file is there");
                    // (read as before: it is not known)
                    assert!(ask(&objects, &files).unwrap().may_be_pointers().contains(&files[gone].blob), "{case}");
                }
            }
        }
        set_workers(None);
        drop(repo);
        let _ = std::fs::remove_dir_all(&top);
    }
}
