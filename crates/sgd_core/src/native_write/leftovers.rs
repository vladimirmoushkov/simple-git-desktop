//! What a removal that was stopped during its last step, the deletion, leaves in the Git folder; for the removals of a
//! half-made worktree ([`half_made`](super::half_made)) and of a submodule (`submodule_remove`).
//!
//! **The proof is the name.** The step that makes a removal final ends with a rename to a name of its own: the registration
//! goes from `worktrees` to `sgd-gone-worktree-<random>`, a submodule's folder, once the index is written without it, from
//! `sgd-removed-<random>` to `sgd-gone-submodule-<random>`. A folder with such a name in the Git folder is of no use to
//! anybody and is deleted by the next removal. The registration takes its note along ([`NOTE`]), which proves the same for
//! the working folder that the note names; that one is deleted first, so the proof stays as long as it is needed.
//!
//! **Without the proof it is only named:** a folder that was set aside (`sgd-half-made-`, `sgd-removed-`) and to which no
//! such note leads can hold the only copy of somebody's work. One that the note of a registration still in `worktrees`
//! names is no leftover at all: the next removal of that worktree puts it back. A registration in which a submodule has its
//! repository is only named too, whatever its name says ([`kept_modules`]).

use super::path_removal::remove_untracked_in;
use super::{failpoint, kept_modules, lock_file};
use crate::links::is_link;
use crate::set_aside;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

/// The names that folders have while they are set aside, and those after which nobody needs them.
pub(crate) const WORKTREE_ASIDE: &str = "sgd-half-made-";
pub(crate) const SUBMODULE_ASIDE: &str = "sgd-removed-";
pub(crate) const WORKTREE_GONE: &str = "sgd-gone-worktree-";
pub(crate) const SUBMODULE_GONE: &str = "sgd-gone-submodule-";
/// In a registration: the name of its working folder while that is set aside, and in the next line where the folder was.
const NOTE: &str = "sgd-removing";

pub(crate) struct Note {
    pub(crate) name: String,
    folder: Option<PathBuf>,
}

impl Note {
    pub(crate) fn write(registration: &Path, name: &str, folder: &Path) -> std::io::Result<()> {
        let mut text = format!("{name}\n").into_bytes();
        text.extend(crate::paths::name_bytes(folder.as_os_str()).unwrap_or_default());
        text.push(b'\n');
        lock_file::write_whole(&registration.join(NOTE), &text, None)
    }

    pub(crate) fn remove(registration: &Path) {
        let _ = std::fs::remove_file(registration.join(NOTE));
    }

    /// None: there is none, or it holds no name that a removal gives.
    pub(crate) fn read(registration: &Path) -> Result<Option<Note>, set_aside::NotSeen> {
        let file = registration.join(NOTE);
        let text = match crate::plain_file::read(&file) {
            Ok(text) => text,
            Err(error) if crate::not_there::is_missing(&error) => return Ok(None),
            Err(error) => return Err((file, error)),
        };
        let end = text.iter().position(|byte| *byte == b'\n').unwrap_or(text.len());
        let Some(name) = std::str::from_utf8(&text[..end]).ok().filter(|name| is_name(name, WORKTREE_ASIDE)) else {
            return Ok(None);
        };
        let folder = text.get(end + 1..).map(|rest| rest.strip_suffix(b"\n").unwrap_or(rest));
        let folder = folder.and_then(crate::paths::from_bytes).filter(|folder| folder.is_absolute());
        Ok(Some(Note { name: name.to_string(), folder }))
    }

    /// Where the folder can be: in the Git folder, or beside its old place when that is another volume.
    fn places(&self, common: &Path) -> Vec<PathBuf> {
        let beside = self.folder.as_ref().map(|folder| folder.with_file_name(&self.name));
        std::iter::once(common.join(&self.name)).chain(beside).collect()
    }

    /// Where the folder is, when it is set aside now.
    pub(crate) fn place(&self, common: &Path) -> Result<Option<PathBuf>, set_aside::NotSeen> {
        for place in self.places(common) {
            match place.symlink_metadata() {
                Ok(_) => return Ok(Some(place)),
                Err(error) if crate::not_there::is_missing(&error) => {}
                Err(error) => return Err((place, error)),
            }
        }
        Ok(None)
    }
}

/// Whether `name` is `prefix` with what `set_aside::name` puts after it.
fn is_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| rest.len() >= 8 && rest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

/// Whether `id` can be one of [`found`].
pub(crate) fn is_one(id: &str) -> bool {
    [WORKTREE_GONE, SUBMODULE_GONE, WORKTREE_ASIDE, SUBMODULE_ASIDE].iter().any(|prefix| is_name(id, prefix))
}

pub(crate) struct Leftover {
    pub(crate) name: String,
    /// The folder that is still there: the working folder, else what is left of its registration.
    pub(crate) folder: PathBuf,
    /// Its removal was final.
    pub(crate) is_proven: bool,
}

/// The folders of `git_directory` with one of the names that belong to no removal of this process.
fn named(git_directory: &Path, prefixes: &[&str]) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(git_directory) else { return Vec::new() };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !prefixes.iter().any(|prefix| is_name(&name, prefix)) || set_aside::is_in_use(&name) {
            continue;
        }
        let path = entry.path();
        if path.symlink_metadata().is_ok_and(|meta| meta.is_dir() && !is_link(&meta)) {
            found.push((name, path));
        }
    }
    found.sort();
    found
}

/// The names that the notes of the registrations in `worktrees` hold.
fn needed(common: &Path) -> Result<Vec<String>, set_aside::NotSeen> {
    let worktrees = common.join("worktrees");
    let registrations = match std::fs::read_dir(&worktrees) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err((worktrees, error)),
    };
    let mut names = Vec::new();
    for registration in registrations {
        let registration = registration.map_err(|error| (worktrees.clone(), error))?;
        names.extend(Note::read(&registration.path())?.map(|note| note.name));
    }
    Ok(names)
}

/// What earlier removals left in `git_directory`. Nothing is changed.
pub(crate) fn found(git_directory: &Path) -> Vec<Leftover> {
    let all = named(git_directory, &[WORKTREE_GONE, SUBMODULE_GONE, WORKTREE_ASIDE, SUBMODULE_ASIDE]);
    if all.is_empty() {
        return Vec::new();
    }
    let (gone, aside): (Vec<_>, Vec<_>) =
        all.into_iter().partition(|(name, _)| is_name(name, WORKTREE_GONE) || is_name(name, SUBMODULE_GONE));
    // (a note that cannot be read hides nothing: what it names is then told once more)
    let mut known = needed(git_directory).unwrap_or_default();
    let mut leftovers = Vec::new();
    for (name, path) in gone {
        let note = if is_name(&name, WORKTREE_GONE) { Note::read(&path).ok().flatten() } else { None };
        known.extend(note.as_ref().map(|note| note.name.clone()));
        if kept_modules::reason(&path).is_some() {
            leftovers.push(Leftover { name, folder: path, is_proven: false });
            continue;
        }
        let folder = note.and_then(|note| note.place(git_directory).ok().flatten()).unwrap_or(path);
        leftovers.push(Leftover { name, folder, is_proven: true });
    }
    for (name, folder) in aside {
        if !known.contains(&name) {
            leftovers.push(Leftover { name, folder, is_proven: false });
        }
    }
    leftovers
}

/// Deletes a folder with everything in it, no link followed.
fn delete(folder: &Path) -> Result<(), String> {
    failpoint("leftover:delete").ok();
    let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else { return Ok(()) };
    let removal = remove_untracked_in(parent, &[PathBuf::from(name)], None);
    if removal.notices.is_empty() { Ok(()) } else { Err(removal.notices.join("; ")) }
}

/// Deletes the leftover `gone` of `git_directory`, whose name is the proof, and first the working folder that its note names.
/// The error says what is still there.
pub(crate) fn finish(git_directory: &Path, gone: &Path) -> Result<(), String> {
    let rest = |place: &Path, why: String| Err(format!("The rest is in {}: {why}.", place.display()));
    let is_registration =
        gone.file_name().and_then(|name| name.to_str()).is_some_and(|name| is_name(name, WORKTREE_GONE));
    if is_registration {
        if let Some(reason) = kept_modules::reason(gone) {
            return rest(gone, reason);
        }
        let seen = Note::read(gone).and_then(|note| match note {
            Some(note) => note.place(git_directory).map(|place| Some((note, place))),
            None => Ok(None),
        });
        match seen {
            Err((path, error)) => return rest(gone, format!("{} could not be read ({error})", path.display())),
            Ok(None) => {}
            Ok(Some((note, Some(place)))) => {
                match needed(git_directory) {
                    Ok(names) if !names.contains(&note.name) => {}
                    Ok(_) => return rest(&place, "a worktree still needs it".to_string()),
                    Err((path, error)) => {
                        return rest(&place, format!("{} could not be read ({error})", path.display()));
                    }
                }
                if let Err(why) = delete(&place) {
                    return rest(&place, why);
                }
            }
            // (a drive that is not connected now: the note is all that knows of the folder there)
            Ok(Some((note, None))) => {
                let beside = note.places(git_directory).pop().and_then(|place| Some(place.parent()?.to_path_buf()));
                if let Some(beside) = beside.filter(|beside| beside.symlink_metadata().is_err()) {
                    return rest(gone, format!("{} is not there now", beside.display()));
                }
            }
        }
        failpoint("leftover:note").ok();
        Note::remove(gone);
    }
    delete(gone).or_else(|why| rest(gone, why))
}

/// Deletes everything in `git_directory` that is proven to be of no use. The answer names what could not be deleted.
pub(crate) fn clean(git_directory: &Path) -> Vec<String> {
    let gone = named(git_directory, &[WORKTREE_GONE, SUBMODULE_GONE]);
    let finished = gone.iter().filter_map(|(_, path)| finish(git_directory, path).err());
    finished.map(|rest| format!("Something of an earlier removal could not be deleted. {rest}")).collect()
}

/// Gives the folder `aside` of a submodule the name that says that its removal is final. The answer is where it is now:
/// under the old name when it is not in the Git folder (a name in the working folder proves nothing) or cannot be renamed.
pub(crate) fn is_final(aside: PathBuf, git_directory: &Path, name: &str) -> PathBuf {
    let there = git_directory.join(name);
    let renamed = match failpoint("submodule-remove:gone") {
        Ok(()) if aside.parent() == Some(git_directory) => std::fs::rename(&aside, &there),
        _ => Err(Error::from(ErrorKind::Other)),
    };
    if renamed.is_ok() { there } else { aside }
}
