//! Removing untracked and ignored paths from a working folder, for the callers that delete more than the writer's
//! proven move does (a worktree being removed takes its ignored files with it).
//!
//! [`remove_untracked`] never follows a link and never leaves the working folder:
//!
//! - **Before each delete** the folder that holds the entry is looked at again: every folder from the working folder
//!   down to it must still be a plain folder (no link, no junction, no file in its place), and the folder must still
//!   be the place it was when it was entered (its canonical path is compared; a folder swapped for a junction after the
//!   check, at any level, answers with another path). The look uses `symlink_metadata`, the same look the writer's
//!   `apply` takes at each of its deletes.
//! - A **link** (a symbolic link, a junction, any other reparse point) is removed as a link: the target is not opened.
//!   A **folder** is emptied entry by entry, each entry looked at without following links, so nothing inside a folder
//!   is reached through a link; a folder goes only when everything in it did.
//! - What cannot be removed (held open by another program, denied, read-only that cannot be cleared, a folder that
//!   changed under the removal) is a **notice**, and the path is not reported as removed. An error that is not "not
//!   there" is never read as "removed": an unreadable answer leaves the path in the notices. A panic in the middle of
//!   a path is the same: the path is reported as not (completely) removed.
//! - A path is reported **removed** only after a last look finds nothing at it.
//!
//! The paths are relative to the working folder, with `/` between parts (the shape of the ignore reader's answers).

use super::worktree_writer::{HELD_OPEN, clear_readonly};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// What [`remove_untracked`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removal {
    /// The paths that are gone, as they were given (a path that was not there counts: it is gone).
    pub removed: Vec<String>,
    /// One sentence for each thing that is still there (a path that stayed whole or in part), for the user; the path
    /// they concern is not in `removed`.
    pub notices: Vec<String>,
}

/// How many sentences one path may add (a folder with a thousand held files is one problem, not a thousand).
const NOTICES_PER_PATH: usize = 8;

/// Removes `paths` (relative to `workdir`, `/` between parts) as described in the module's text. Nothing here fails as
/// a whole: the answer says path by path what happened.
pub fn remove_untracked(workdir: &Path, paths: &[String]) -> Removal {
    let workdir = super::resolved_folder(workdir);
    let root = std::fs::canonicalize(&workdir);
    let mut out = Removal::default();
    for path in paths {
        let Ok(root) = &root else {
            out.notices.push(format!("{path} was left as it is (the working folder cannot be looked at)"));
            continue;
        };
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| remove_one(&workdir, root, path)));
        match attempt {
            Ok(Ok(())) => out.removed.push(path.clone()),
            Ok(Err(notes)) => out.notices.extend(notes),
            Err(_) => out.notices.push(format!("{path} was not removed completely (the removal failed unexpectedly)")),
        }
    }
    out
}

/// The sentences of one path, capped.
struct Notes {
    lines: Vec<String>,
    more: usize,
}

impl Notes {
    fn new() -> Notes {
        Notes { lines: Vec::new(), more: 0 }
    }

    fn add(&mut self, line: String) {
        if self.lines.len() < NOTICES_PER_PATH {
            self.lines.push(line);
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.more > 0 {
            self.lines.push(format!("and {} more that could not be removed", self.more));
        }
        self.lines
    }
}

/// A folder that is being emptied, and the proof that it is still the one that was looked at.
struct Folder {
    path: PathBuf,
    canonical: PathBuf,
}

impl Folder {
    /// The folder still resolves to the place it did when it was looked at.
    fn unchanged(&self) -> bool {
        std::fs::canonicalize(&self.path).is_ok_and(|now| now == self.canonical)
    }
}

fn remove_one(workdir: &Path, root: &Path, rel: &str) -> Result<(), Vec<String>> {
    let alone = |text: String| vec![text];
    if !super::path_rules::only_plain_components(rel) {
        return Err(alone(format!("{rel} was left as it is (it is not a name inside the working folder)")));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err(alone(format!("{rel} was left as it is (it is Git's own)")));
    }
    if let Err(error) = super::failpoint(&format!("remove-untracked:{rel}")) {
        return Err(alone(format!("{rel} was left as it is ({error})")));
    }
    let (name, folders) = parts.split_last().expect("a path has a part");
    let Some(parent) = verified_folder(workdir, root, folders, rel)? else { return Ok(()) };
    let mut notes = Notes::new();
    let gone = delete_entry(root, &parent, OsStr::new(name), rel, &mut notes);
    // the last look: gone is what a look finds, not what a delete said
    let missing = matches!(std::fs::symlink_metadata(parent.path.join(name)),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory));
    if gone && missing && parent.unchanged() {
        return Ok(());
    }
    let mut lines = notes.finish();
    if lines.is_empty() {
        lines.push(format!("{rel} could not be checked after it was removed and is not counted as removed"));
    }
    Err(lines)
}

/// The folder `folders` below the working folder, looked at without following links. `Ok(None)` when a folder on the way
/// is not there: so the path is not either.
fn verified_folder(workdir: &Path, root: &Path, folders: &[&str], rel: &str) -> Result<Option<Folder>, Vec<String>> {
    let mut current = workdir.to_path_buf();
    let before = std::fs::canonicalize(&current).ok();
    for part in folders {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if link_like(&meta) => {
                return Err(vec![format!(
                    "{rel} was left as it is ({} is a link, which is not followed)",
                    shown(workdir, &current)
                )]);
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(vec![format!(
                    "{rel} was left as it is ({} is a file where a folder is needed)",
                    shown(workdir, &current)
                )]);
            }
            Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                return Ok(None);
            }
            Err(error) => {
                return Err(vec![format!(
                    "{rel} was left as it is ({} could not be looked at: {})",
                    shown(workdir, &current),
                    reason(&error)
                )]);
            }
        }
    }
    let canonical = match std::fs::canonicalize(&current) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(vec![format!("{rel} was left as it is ({})", reason(&error))]),
    };
    if !canonical.starts_with(root) || before.as_deref() != Some(root) {
        return Err(vec![format!("{rel} was left as it is (a folder above it leads out of the working folder)")]);
    }
    Ok(Some(Folder { path: current, canonical }))
}

/// Removes `name` inside `parent`; whether it is gone. What stays is told in `notes`.
fn delete_entry(root: &Path, parent: &Folder, name: &OsStr, rel: &str, notes: &mut Notes) -> bool {
    let path = parent.path.join(name);
    if let Err(error) = super::failpoint(&format!("remove-untracked:entry:{rel}")) {
        notes.add(format!("{rel} was left as it is ({error})"));
        return false;
    }
    // right before the delete: the folder above is the one that was checked
    if !parent.unchanged() {
        notes.add(format!("{rel} was left as it is (a folder above it changed while it was being removed)"));
        return false;
    }
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return true;
        }
        Err(error) => {
            notes.add(format!("{rel} was left as it is (it could not be looked at: {})", reason(&error)));
            return false;
        }
    };
    let removed = if link_like(&meta) {
        // the link itself: never its target
        std::fs::remove_file(&path).or_else(|first| std::fs::remove_dir(&path).map_err(|_| first))
    } else if meta.is_dir() {
        return delete_folder(root, parent, &path, rel, notes);
    } else {
        remove_file(&path)
    };
    match removed {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

fn delete_folder(root: &Path, parent: &Folder, path: &Path, rel: &str, notes: &mut Notes) -> bool {
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(error) => {
            notes.add(format!("{rel} was left as it is ({})", reason(&error)));
            return false;
        }
    };
    // a plain folder of the parent: its place is directly under the parent's, inside the working folder
    if !canonical.starts_with(root) || canonical.parent() != Some(parent.canonical.as_path()) {
        notes.add(format!("{rel} was left as it is (it leads out of the folder that holds it)"));
        return false;
    }
    let folder = Folder { path: path.to_path_buf(), canonical };
    let entries = match std::fs::read_dir(&folder.path) {
        Ok(entries) => entries,
        Err(error) => {
            notes.add(format!("{rel} could not be emptied ({}) and was left as it is", reason(&error)));
            return false;
        }
    };
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => names.push(entry.file_name()),
            Err(error) => {
                notes.add(format!("{rel} could not be listed completely ({}) and was left as it is", reason(&error)));
                return false;
            }
        }
    }
    let mut all_gone = true;
    for child in &names {
        let child_rel = format!("{rel}/{}", child.to_string_lossy());
        if !delete_entry(root, &folder, child, &child_rel, notes) {
            all_gone = false;
        }
    }
    if !all_gone {
        return false;
    }
    // the folder itself, once it is empty and still the one that was emptied
    if !parent.unchanged() || !folder.unchanged() {
        notes.add(format!("{rel} was left as it is (it changed while it was being removed)"));
        return false;
    }
    match std::fs::remove_dir(&folder.path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

/// A file, its read-only mark cleared first.
fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            clear_readonly(path);
            std::fs::remove_file(path).map_err(|_| first)
        }
    }
}

/// A link of any kind: a symbolic link, a junction or another reparse point.
#[cfg(windows)]
fn link_like(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn link_like(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn shown(workdir: &Path, path: &Path) -> String {
    path.strip_prefix(workdir).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// An operating-system error in words for the user, without its number.
fn reason(error: &std::io::Error) -> String {
    // 32 sharing violation, 33 lock violation (Windows): another program has the file open
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        return HELD_OPEN.to_string();
    }
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        return "access was denied".to_string();
    }
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}
