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
//!   Outside Windows the folders on the way are held open and every delete is made by name below the last of them
//!   (`held_walk`): the look compares what each folder is, and a folder that is exchanged after it leads nowhere else.
//!   Several threads do that (`together`), each with these looks before each of its deletes.
//! - A **link** (a symbolic link, a junction) is removed as a link: the target is not opened.
//!   A **folder** is emptied entry by entry, each entry looked at without following links, so nothing inside a folder
//!   is reached through a link; a folder goes only when everything in it did.
//! - What cannot be removed (held open by another program, denied, read-only that cannot be cleared, a folder that
//!   changed under the removal) is a **notice**, and the path is not reported as removed. An error that is not "not
//!   there" is never read as "removed": an unreadable answer leaves the path in the notices. A panic in the middle of
//!   a path is the same: the path is reported as not (completely) removed.
//! - A path is reported **removed** only after a last look finds nothing at it.
//!
//! - **Only exact names.** A part that this system would read as another name is refused: on Windows one ending in a
//!   dot or a space, with a `:`, a reserved device name, an 8.3 short name or any spelling of `.git` (`path_rules::
//!   alias_problem`). A part that exists on the disk
//!   under another spelling (capitals, a short name) is refused too: every part must be a name in its folder's
//!   listing, byte for byte. The deletes themselves are made on `\\?\` paths, which Windows does not rewrite, so the
//!   name that is deleted is the name that was looked at.
//!
//! The paths are relative to the working folder, with `/` between parts (the shape of the ignore reader's answers).

use super::worktree_writer::HELD_OPEN;
#[cfg(windows)]
use super::worktree_writer::clear_readonly;
use crate::links::is_link;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
mod held_walk;
#[cfg(unix)]
mod together;
#[cfg(all(test, unix))]
mod together_tests;

/// The names of the folders looked at in one call, to tell a part that is spelled exactly from one that only means it.
type Listings = HashMap<PathBuf, HashSet<OsString>>;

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
///
/// To delete new files that a person has picked, ask `same_names::tracked_otherwise` first: a new name can be a
/// tracked file under another spelling, whose changes are nowhere else.
pub fn remove_untracked(workdir: &Path, paths: &[String]) -> Removal {
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    remove_untracked_in(workdir, &paths, None)
}

/// [`remove_untracked`] for a working folder the caller has already looked at: `identity` is what
/// [`lock_owner::file_identity`](super::lock_owner::file_identity) answered for it. A folder that answers otherwise (a
/// plain folder that was renamed into its name, which a canonical path does not show) is not deleted in. A name that is
/// not text is removed like any other; [`Removal`] has it as it is shown.
pub fn remove_untracked_in(workdir: &Path, paths: &[PathBuf], identity: Option<&str>) -> Removal {
    let shown = |path: &PathBuf| path.to_string_lossy().into_owned();
    // A working folder that is itself a link (a junction put under its name after the caller looked at it) is not
    // somewhere to delete in: canonicalizing it below would make its target the root, and every listed name there
    // would go. The caller's own path is looked at before it is resolved.
    if std::fs::symlink_metadata(workdir).is_ok_and(|meta| is_link(&meta)) {
        return Removal {
            removed: Vec::new(),
            notices: paths
                .iter()
                .map(shown)
                .map(|path| format!("{path} was left as it is (the working folder is a link, which is not followed)"))
                .collect(),
        };
    }
    let workdir = super::resolved_folder(workdir);
    let root = std::fs::canonicalize(&workdir);
    let anchor = Arc::new(Anchor {
        path: workdir.clone(),
        identity: super::lock_owner::file_identity(&workdir),
        pinned: pinned_walk_holds(&workdir),
        relative: relative_deletes(),
    });
    if identity.is_some() && anchor.identity.as_deref() != identity {
        return Removal {
            removed: Vec::new(),
            notices: paths
                .iter()
                .map(shown)
                .map(|path| format!("{path} was left as it is (the working folder was replaced by another one)"))
                .collect(),
        };
    }
    #[cfg(unix)]
    if let Ok(root) = &root
        && !super::failpoint_armed()
        && let Some(names) = names_of_the_folder(paths)
    {
        return remove_names(&workdir, root, &anchor, paths, names);
    }
    let mut out = Removal::default();
    let mut listings = Listings::new();
    for given in paths {
        let path = shown(given);
        let Ok(root) = &root else {
            out.notices.push(format!("{path} was left as it is (the working folder cannot be looked at)"));
            continue;
        };
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            remove_one(&workdir, root, &anchor, given, &path, &mut listings)
        }));
        match attempt {
            Ok(Ok(())) => out.removed.push(path),
            Ok(Err(notes)) => out.notices.extend(notes),
            Err(_) => out.notices.push(unexpected(&path)),
        }
    }
    out
}

/// Tests: `hook` is called with each entry by the thread that is about to handle it, in the removals this thread asks for.
#[cfg(all(test, unix))]
pub(crate) fn before_each_entry(hook: Option<held_walk::Before>) {
    held_walk::BEFORE.set(hook);
}

fn unexpected(path: &str) -> String {
    format!("{path} was not removed completely (the removal failed unexpectedly)")
}

/// The paths as names in the working folder itself, when all of them are that and each is given once. (Of two paths where one is
/// in the other, or the same, the second is asked for when the first is gone.)
#[cfg(unix)]
fn names_of_the_folder(paths: &[PathBuf]) -> Option<Vec<std::ffi::CString>> {
    let mut seen = HashSet::new();
    let is_name = |path: &Path| path.components().count() == 1 && path.file_name() == Some(path.as_os_str());
    paths
        .iter()
        .map(|path| (is_name(path) && seen.insert(path)).then(|| held_walk::c_name(path.as_os_str()).ok()).flatten())
        .collect()
}

/// [`remove_one`] for all the `names` of the working folder together, so that several threads can work: each is checked as
/// there before the first is deleted, and looked for at the end.
#[cfg(unix)]
fn remove_names(
    workdir: &Path,
    root: &Path,
    anchor: &Arc<Anchor>,
    paths: &[PathBuf],
    names: Vec<std::ffi::CString>,
) -> Removal {
    let mut listings = Listings::new();
    let failed = |rel: &str| Err(vec![unexpected(rel)]);
    let shown: Vec<String> = paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();
    let checks: Vec<Result<Option<Folder>, Vec<String>>> = paths
        .iter()
        .zip(&shown)
        .map(|(path, rel)| {
            let check = || checked(workdir, root, anchor, path, rel, &mut listings);
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)).unwrap_or_else(|_| failed(rel).map(|()| None))
        })
        .collect();
    let mut there = Vec::new();
    let mut parent = None;
    for (check, name) in checks.iter().zip(names) {
        if let Ok(Some(folder)) = check {
            parent = Some(folder);
            there.push(name);
        }
    }
    let answers = match parent {
        Some(parent) => delete_below(workdir, parent, &[], "", there),
        None => Vec::new(),
    };
    let mut answers = answers.into_iter();
    let mut out = Removal::default();
    for ((path, rel), check) in paths.iter().zip(shown).zip(checks) {
        let done = match check {
            Ok(None) => Ok(()),
            Err(notes) => Err(notes),
            Ok(Some(parent)) => match answers.next().flatten() {
                Some((gone, notes)) => looked_for(&parent, path.as_os_str(), &rel, gone, notes),
                None => failed(&rel),
            },
        };
        match done {
            Ok(()) => out.removed.push(rel),
            Err(notes) => out.notices.extend(notes),
        }
    }
    out
}

/// Deletes the `names` in `parent`, the folder `folders` below the working folder (`rel` in the notices).
#[cfg(unix)]
fn delete_below(
    workdir: &Path,
    parent: &Folder,
    folders: &[&OsStr],
    rel: &str,
    names: Vec<std::ffi::CString>,
) -> Vec<Option<(bool, Notes)>> {
    let way = match held_walk::Way::to(&parent.anchor.path, folders) {
        Ok(way) => way,
        Err(error) => {
            let told = |name: &std::ffi::CString| {
                let name = name.to_string_lossy();
                let rel = if rel.is_empty() { name.into_owned() } else { format!("{rel}/{name}") };
                let mut notes = Notes::new();
                notes.add(format!("{rel} was left as it is ({})", reason(&error)));
                Some((false, notes))
            };
            return names.iter().map(told).collect();
        }
    };
    // (what is held open now is the folder that was looked at above)
    let changed = || {
        (!parent.unchanged()).then(|| match shown(workdir, &parent.path) {
            _ if folders.is_empty() => "the working folder".to_string(),
            folder => format!("the folder {folder} or one above it"),
        })
    };
    together::delete(way, rel, names, &changed)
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

    #[cfg(unix)]
    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// What was told of the entries of a folder, one after the other.
    #[cfg(unix)]
    fn append(&mut self, more: Notes) {
        more.lines.into_iter().for_each(|line| self.add(line));
        self.more += more.more;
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
    anchor: Arc<Anchor>,
}

/// The working folder as it was when the removal began: its file id tells it from another plain folder that was
/// renamed into its name (the canonical path of the two is the same).
struct Anchor {
    path: PathBuf,
    identity: Option<String>,
    /// The working folder is on a file system whose folder pins are known to hold (NTFS): the pinned walk may be used.
    /// Elsewhere (ReFS, FAT, a share served by another system, a file system driver in user mode) every entry is
    /// looked at as on Unix.
    #[cfg_attr(not(windows), allow(dead_code))]
    pinned: bool,
    /// S3 F4, an experiment (off unless `SIMPLE_GIT_DESKTOP_S3_RELATIVE_DELETE=1`): the pinned walk deletes each file
    /// and link by its name below the held folder, on one handle, instead of by its full path.
    #[cfg_attr(not(windows), allow(dead_code))]
    relative: bool,
}

impl Anchor {
    fn holds(&self) -> bool {
        super::lock_owner::file_identity(&self.path) == self.identity
    }
}

impl Folder {
    /// The folder still resolves to the place it did when it was looked at, and the working folder is still the one
    /// the removal began in.
    fn unchanged(&self) -> bool {
        std::fs::canonicalize(&self.path).is_ok_and(|now| now == self.canonical) && self.anchor.holds()
    }
}

/// Removes `path`; `rel` is the same as text, for the rules about names (which look for ASCII) and for the notices.
fn remove_one(
    workdir: &Path,
    root: &Path,
    anchor: &Arc<Anchor>,
    path: &Path,
    rel: &str,
    listings: &mut Listings,
) -> Result<(), Vec<String>> {
    let Some(parent) = checked(workdir, root, anchor, path, rel, listings)? else { return Ok(()) };
    let name = path.file_name().expect("a path has a part");
    #[cfg(windows)]
    let (gone, notes) = {
        let mut notes = Notes::new();
        (delete_entry(root, &parent, name, rel, &mut notes), notes)
    };
    #[cfg(unix)]
    let (gone, notes) = {
        let folders: Vec<&OsStr> = path.parent().map_or(Vec::new(), |folder| folder.iter().collect());
        let above = rel.rsplit_once('/').map_or("", |(above, _)| above);
        match held_walk::c_name(name) {
            Ok(name) => delete_below(workdir, &parent, &folders, above, vec![name]).pop().flatten(),
            Err(error) => {
                let mut notes = Notes::new();
                notes.add(format!("{rel} was left as it is ({})", reason(&error)));
                Some((false, notes))
            }
        }
        .ok_or_else(|| vec![unexpected(rel)])?
    };
    looked_for(&parent, name, rel, gone, notes)
}

/// What is asked before `path` is deleted: whether it is a name inside the working folder that may go, and the folder that has
/// it. `Ok(None)`: a folder on the way is not there, so the path is not either.
fn checked(
    workdir: &Path,
    root: &Path,
    anchor: &Arc<Anchor>,
    path: &Path,
    rel: &str,
    listings: &mut Listings,
) -> Result<Option<Folder>, Vec<String>> {
    let alone = |text: String| vec![text];
    if !super::path_rules::only_plain_components(rel) {
        return Err(alone(format!("{rel} was left as it is (it is not a name inside the working folder)")));
    }
    let parts: Vec<&OsStr> = path.iter().collect();
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err(alone(format!("{rel} was left as it is (it is Git's own)")));
    }
    // every spelling this system reads as another name is refused (a part ending in a dot or a space, a short name, a
    // device name, a `:`) and every spelling of `.git`, whatever core.protectNTFS says
    if let Some(why) = super::path_rules::alias_problem(rel) {
        let why = if why == "a .git folder" { "it is Git's own".to_string() } else { why.to_string() };
        return Err(alone(format!("{rel} was left as it is ({why})")));
    }
    if let Err(error) = super::failpoint(&format!("remove-untracked:{rel}")) {
        return Err(alone(format!("{rel} was left as it is ({error})")));
    }
    let (name, folders) = parts.split_last().expect("a path has a part");
    let Some(parent) = verified_folder(workdir, root, anchor, folders, rel, listings)? else { return Ok(None) };
    if let Err(note) = spelled_exactly(listings, &parent.path, name, rel) {
        return Err(alone(note));
    }
    Ok(Some(parent))
}

/// The last look at `name` in `parent`: gone is what a look finds, not what a delete said.
fn looked_for(parent: &Folder, name: &OsStr, rel: &str, gone: bool, notes: Notes) -> Result<(), Vec<String>> {
    let missing = matches!(std::fs::symlink_metadata(wide(&parent.path.join(name))),
        Err(error) if crate::not_there::is_absent(&error));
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
fn verified_folder(
    workdir: &Path,
    root: &Path,
    anchor: &Arc<Anchor>,
    folders: &[&OsStr],
    rel: &str,
    listings: &mut Listings,
) -> Result<Option<Folder>, Vec<String>> {
    let mut current = workdir.to_path_buf();
    let before = std::fs::canonicalize(&current).ok();
    for part in folders {
        if let Err(note) = spelled_exactly(listings, &current, part, rel) {
            return Err(vec![note]);
        }
        current.push(part);
        match std::fs::symlink_metadata(wide(&current)) {
            Ok(meta) if is_link(&meta) => {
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
            Err(error) if crate::not_there::is_absent(&error) => {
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
        Err(error) if crate::not_there::is_missing(&error) => return Ok(None),
        Err(error) => return Err(vec![format!("{rel} was left as it is ({})", reason(&error))]),
    };
    if !canonical.starts_with(root) || before.as_deref() != Some(root) {
        return Err(vec![format!("{rel} was left as it is (a folder above it leads out of the working folder)")]);
    }
    Ok(Some(Folder { path: current, canonical, anchor: Arc::clone(anchor) }))
}

/// Removes `name` inside `parent`; whether it is gone. What stays is told in `notes`.
#[cfg(windows)]
fn delete_entry(root: &Path, parent: &Folder, name: &OsStr, rel: &str, notes: &mut Notes) -> bool {
    let path = wide(&parent.path.join(name));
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
        Err(error) if crate::not_there::is_absent(&error) => {
            return true;
        }
        Err(error) => {
            notes.add(format!("{rel} was left as it is (it could not be looked at: {})", reason(&error)));
            return false;
        }
    };
    let removed = if is_link(&meta) {
        // the link itself: never its target
        std::fs::remove_file(&path).or_else(|first| std::fs::remove_dir(&path).map_err(|_| first))
    } else if meta.is_dir() {
        return delete_folder(root, parent, &path, rel, notes);
    } else {
        remove_file(&path)
    };
    match removed {
        Ok(()) => true,
        Err(error) if crate::not_there::is_missing(&error) => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

#[cfg(windows)]
fn delete_folder(root: &Path, parent: &Folder, path: &Path, rel: &str, notes: &mut Notes) -> bool {
    if parent.anchor.pinned {
        return delete_folder_pinned(root, parent, path, rel, notes);
    }
    #[cfg(test)]
    CHECKED_WALKS.with(|count| count.set(count.get() + 1));
    delete_folder_checked(root, parent, path, rel, notes)
}

#[cfg(test)]
thread_local! {
    /// Tests: the folders this thread emptied by the checked walk, and a file system name to answer instead of the
    /// working folder's own.
    static CHECKED_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FILE_SYSTEM: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// Tests: the relative deletes on or off for the removals this thread starts, whatever the environment says.
    static RELATIVE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: the entries deleted by their name below a held folder (on any thread).
#[cfg(all(test, windows))]
static RELATIVE_DONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether the pinned walk deletes by names below the held folder (S3 F4): an experiment, compared with the deletes by
/// full path in one night's run of one build, so it is read from `SIMPLE_GIT_DESKTOP_S3_RELATIVE_DELETE` (`1`: on).
fn relative_deletes() -> bool {
    #[cfg(test)]
    if let Some(on) = RELATIVE.with(std::cell::Cell::get) {
        return on;
    }
    static FROM_ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FROM_ENV.get_or_init(|| std::env::var("SIMPLE_GIT_DESKTOP_S3_RELATIVE_DELETE").is_ok_and(|value| value == "1"))
}

/// Whether the pinned walk may be used below `workdir`: Windows, and the working folder's file system is NTFS (read
/// once per removal, from a handle of the folder). The pin's claim (a folder held open without delete sharing cannot be
/// renamed or removed, nor any folder above it) is NTFS behaviour; it is not proven on ReFS, FAT, shares served by other
/// systems or file system drivers in user mode, which get the per-entry checks instead.
pub(super) fn pinned_walk_holds(workdir: &Path) -> bool {
    #[cfg(test)]
    if let Some(name) = FILE_SYSTEM.with(|name| name.borrow().clone()) {
        return cfg!(windows) && name == "NTFS";
    }
    #[cfg(windows)]
    {
        file_system_name(workdir).is_some_and(|name| name == "NTFS")
    }
    #[cfg(not(windows))]
    {
        let _ = workdir;
        false
    }
}

/// The name of the file system that holds `folder` ("NTFS", "ReFS", "FAT32", ...), from a handle of the folder.
#[cfg(windows)]
fn file_system_name(folder: &Path) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    let opened = std::fs::OpenOptions::new()
        .access_mode(0x80) // FILE_READ_ATTRIBUTES
        .share_mode(7)
        .custom_flags(0x0200_0000 | 0x0020_0000) // a folder; a reparse point is not followed
        .open(wide(folder))
        .ok()?;
    let mut name = [0u16; 64];
    // SAFETY: an open handle; the name buffer's length is passed; the other out-parameters are not asked for.
    let answered = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW(
            opened.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if answered == 0 {
        return None;
    }
    let end = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..end]))
}

#[cfg(windows)]
fn delete_folder_checked(root: &Path, parent: &Folder, path: &Path, rel: &str, notes: &mut Notes) -> bool {
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) if crate::not_there::is_missing(&error) => return true,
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
    let folder = Folder { path: wide(path), canonical, anchor: Arc::clone(&parent.anchor) };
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
        Err(error) if crate::not_there::is_missing(&error) => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

/// A held folder with at least this many files and links in it has them removed in parallel chunks.
#[cfg(windows)]
const PARALLEL_ENTRIES: usize = 256;
/// How many consecutive entries a worker takes at a time.
#[cfg(windows)]
const PARALLEL_CHUNK: usize = 64;

/// What the listing says an entry is (Windows: the pinned walk).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg(windows)]
enum Kind {
    File,
    Folder,
    Link,
}

/// The pinned way (Windows): every folder on the way down is held open, without delete sharing, from the moment it is
/// entered until it is gone. While a folder is held open neither it nor any folder above it can be renamed, removed or
/// replaced by another handle, so none of them can be swapped for a junction: the open is the check, and the names of
/// the entries inside are deleted below a place that cannot move. The entry kinds come from the listing.
#[cfg(windows)]
fn delete_folder_pinned(root: &Path, parent: &Folder, path: &Path, rel: &str, notes: &mut Notes) -> bool {
    // the first folder of a path: its parent was checked just before (`delete_entry`), the pin is taken now, and the
    // resolved place is compared once the pin holds (nothing can change it from here on)
    let pin = match pin_folder(path, rel, notes) {
        Pin::Held(pin) => pin,
        other => return other.settle(path),
    };
    let Ok(canonical) = std::fs::canonicalize(path) else {
        notes.add(format!("{rel} was left as it is (it could not be looked at)"));
        return false;
    };
    if !canonical.starts_with(root) || canonical.parent() != Some(parent.canonical.as_path()) {
        notes.add(format!("{rel} was left as it is (it leads out of the folder that holds it)"));
        return false;
    }
    if !parent.unchanged() {
        notes.add(format!("{rel} was left as it is (a folder above it changed while it was being removed)"));
        return false;
    }
    empty_pinned(&parent.anchor, pin, path, rel, notes, Some(parent))
}

/// What opening a folder to hold it found.
#[cfg(windows)]
enum Pin {
    Held(std::fs::File),
    /// Not there any more.
    Gone,
    /// A link (or a file) where the listing said folder: removed as what it is, never entered.
    Link,
    /// Could not be opened (the notice is made).
    Failed,
}

#[cfg(windows)]
impl Pin {
    /// What is left to do for an answer other than `Held`: whether the path is gone.
    fn settle(self, path: &Path) -> bool {
        match self {
            Pin::Gone => true,
            Pin::Failed | Pin::Held(_) => false,
            Pin::Link => std::fs::remove_file(wide(path))
                .or_else(|first| std::fs::remove_dir(wide(path)).map_err(|_| first))
                .is_ok(),
        }
    }
}

/// Opens `path` as a folder to hold, without following a reparse point, and looks at what was opened.
#[cfg(windows)]
fn pin_folder(path: &Path, rel: &str, notes: &mut Notes) -> Pin {
    use std::os::windows::fs::OpenOptionsExt;
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(3) // read | write: no delete, so the folder cannot be moved or replaced while it is held
        .custom_flags(0x0200_0000 | 0x0020_0000) // backup semantics (a folder), do not follow a reparse point
        .open(wide(path));
    let file = match opened {
        Ok(file) => file,
        Err(error) if crate::not_there::is_absent(&error) => {
            return Pin::Gone;
        }
        Err(error) => {
            notes.add(format!("{rel} could not be emptied ({}) and was left as it is", reason(&error)));
            return Pin::Failed;
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_dir() => Pin::Held(file),
        // a link, or a file by now
        Ok(_) => Pin::Link,
        Err(error) => {
            notes.add(format!("{rel} could not be looked at ({}) and was left as it is", reason(&error)));
            Pin::Failed
        }
    }
}

/// Empties the pinned folder `pin` (at `path`), then removes it.
#[cfg(windows)]
fn empty_pinned(
    anchor: &Arc<Anchor>,
    pin: std::fs::File,
    path: &Path,
    rel: &str,
    notes: &mut Notes,
    top_parent: Option<&Folder>,
) -> bool {
    use std::os::windows::fs::MetadataExt;
    if !anchor.holds() {
        notes.add(format!("{rel} was left as it is (the working folder was replaced while it was being removed)"));
        return false;
    }
    let entries = match std::fs::read_dir(wide(path)) {
        Ok(entries) => entries,
        Err(error) => {
            notes.add(format!("{rel} could not be emptied ({}) and was left as it is", reason(&error)));
            return false;
        }
    };
    let mut listed: Vec<(std::ffi::OsString, Kind)> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                notes.add(format!("{rel} could not be listed completely ({}) and was left as it is", reason(&error)));
                return false;
            }
        };
        // the listing's own answer (on Windows it comes with the names, nothing is looked at again)
        let kind = match entry.metadata() {
            Ok(meta) if is_link(&meta) => Kind::Link,
            Ok(meta) if meta.is_dir() || meta.file_attributes() & 0x10 != 0 => Kind::Folder,
            Ok(_) => Kind::File,
            Err(error) => {
                notes.add(format!("{rel} could not be listed completely ({}) and was left as it is", reason(&error)));
                return false;
            }
        };
        listed.push((entry.file_name(), kind));
    }
    // The files and links of a big folder go in parallel chunks, while the folder is held and before any of its
    // folders is entered; each entry's notes are kept and told below in the listing's order, so they read as the
    // serial walk's. With a failpoint set (a test; the hook belongs to this thread) everything runs in order here.
    let loose = listed.iter().filter(|(_, kind)| *kind != Kind::Folder).count();
    let mut done: Vec<Option<(bool, Vec<String>)>> = Vec::new();
    let held = anchor.relative.then_some(&pin);
    if loose >= PARALLEL_ENTRIES && !super::failpoint_armed() {
        let at: Vec<usize> = (0..listed.len()).filter(|&i| listed[i].1 != Kind::Folder).collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let answers = super::worktree_writer::parallel_removal(
            &at,
            &stop,
            || (),
            |_, &i| {
                let (name, kind) = &listed[i];
                let child_rel = format!("{rel}/{}", name.to_string_lossy());
                let mut local = Notes::new();
                let gone = remove_entry(held, &path.join(name), name, *kind, &child_rel, &mut local);
                (gone, local.lines)
            },
            &|| {},
            PARALLEL_CHUNK,
        );
        done = vec![None; listed.len()];
        for (slot, answer) in at.iter().zip(answers) {
            done[*slot] = answer;
        }
    }
    let mut all_gone = true;
    for (position, (name, kind)) in listed.iter().enumerate() {
        let child_rel = format!("{rel}/{}", name.to_string_lossy());
        if let Some(Some((gone, lines))) = done.get_mut(position).map(Option::take) {
            if !gone && !remove_what_it_became(anchor, &path.join(name), &child_rel, lines, notes) {
                all_gone = false;
            }
            continue;
        }
        if let Err(error) = super::failpoint(&format!("remove-untracked:entry:{child_rel}")) {
            notes.add(format!("{child_rel} was left as it is ({error})"));
            all_gone = false;
            continue;
        }
        let child = path.join(name);
        let gone = match kind {
            Kind::Folder => match pin_folder(&child, &child_rel, notes) {
                Pin::Held(child_pin) => empty_pinned(anchor, child_pin, &child, &child_rel, notes, None),
                other => other.settle(&child),
            },
            other => {
                let mut local = Notes::new();
                remove_entry(held, &child, name, *other, &child_rel, &mut local)
                    || remove_what_it_became(anchor, &child, &child_rel, local.lines, notes)
            }
        };
        if !gone {
            all_gone = false;
        }
    }
    if !all_gone {
        return false;
    }
    if !anchor.holds() || top_parent.is_some_and(|parent| !parent.unchanged()) {
        notes.add(format!("{rel} was left as it is (it changed while it was being removed)"));
        return false;
    }
    // the pin goes, and the empty folder with it: a junction that took its place in this instant is removed as a link,
    // never entered
    drop(pin);
    match std::fs::remove_dir(wide(path)) {
        Ok(()) => true,
        Err(error) if crate::not_there::is_missing(&error) => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

/// For an entry that did not go as the file or link that the listing said: a folder can have come in its place since, and goes
/// as one, or a link to a folder, which goes as the link (never what it leads to). Whether it is gone; if not, `lines` says
/// why when it is neither.
#[cfg(windows)]
fn remove_what_it_became(anchor: &Arc<Anchor>, path: &Path, rel: &str, lines: Vec<String>, notes: &mut Notes) -> bool {
    match std::fs::symlink_metadata(wide(path)) {
        Ok(meta) if is_link(&meta) => return remove_kind(path, Kind::Link, rel, notes),
        Ok(meta) if meta.is_dir() => {}
        _ => {
            lines.into_iter().for_each(|line| notes.add(line));
            return false;
        }
    }
    match pin_folder(path, rel, notes) {
        Pin::Held(pin) => empty_pinned(anchor, pin, path, rel, notes, None),
        other => other.settle(path),
    }
}

/// A file or a link of a pinned folder, by the kind its listing gave. With the relative deletes on (`held`: the folder's
/// pin) it is opened by its name below the held folder and deleted on that handle; when that does not work, the delete
/// by full path gives today's answer and notes.
#[cfg(windows)]
fn remove_entry(
    held: Option<&std::fs::File>,
    path: &Path,
    name: &OsStr,
    kind: Kind,
    rel: &str,
    notes: &mut Notes,
) -> bool {
    if let Some(folder) = held
        && delete_relative(folder, name, kind)
    {
        #[cfg(test)]
        RELATIVE_DONE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return true;
    }
    remove_kind(path, kind, rel, notes)
}

/// Deletes `name` below the held `folder`: one open by the name relative to the folder's handle (a link as the link, a
/// file only as a file), and the POSIX delete that ignores the read-only bit on that handle. False when either is not
/// done, for whatever reason: the caller then deletes by the full path.
#[cfg(windows)]
fn delete_relative(folder: &std::fs::File, name: &OsStr, kind: Kind) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FileDispositionInfoEx, SetFileInformationByHandle};
    const EX_DELETE_POSIX_IGNORE_READONLY: u32 = 0x1 | 0x2 | 0x10;
    let Ok(file) = open_below(folder, name, 0, kind == Kind::File) else { return false };
    let flags = EX_DELETE_POSIX_IGNORE_READONLY;
    // SAFETY: a handle that was just opened with delete access; the flags are a FILE_DISPOSITION_INFO_EX, alive for the call.
    unsafe {
        SetFileInformationByHandle(file.as_raw_handle(), FileDispositionInfoEx, (&raw const flags).cast(), 4) != 0
    }
}

/// Opens `path` to hold it (see [`pin_folder`]) when it is a folder, and no link to one.
#[cfg(windows)]
pub(super) fn hold_folder(path: &Path) -> Option<std::fs::File> {
    match pin_folder(path, "", &mut Notes::new()) {
        Pin::Held(folder) => Some(folder),
        _ => None,
    }
}

/// Where the open `folder` really is: its path without any link, as the file system has it.
#[cfg(windows)]
pub(super) fn real_path(folder: &std::fs::File) -> Option<std::ffi::OsString> {
    final_path(folder, 0)
}

/// `GetFinalPathNameByHandleW` with its `flags`.
#[cfg(windows)]
fn final_path(file: &std::fs::File, flags: u32) -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut path = vec![0u16; 1024];
    loop {
        // SAFETY: an open handle, and a buffer of the length that is given.
        let needed =
            unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, flags) }
                as usize;
        match needed {
            0 => return None,
            _ if needed < path.len() => return Some(std::ffi::OsString::from_wide(&path[..needed])),
            // (it says how much it needs; no path of Windows is longer than this)
            _ if needed > 40_000 => return None,
            _ => path.resize(needed + 1, 0),
        }
    }
}

/// The path of the open `file` in its volume, as the system has it now (with a handle's own spelling of it): another one after
/// the file, or a folder above it, got another name. None when it has none any more, or cannot be asked.
#[cfg(windows)]
pub(super) fn opened_path(file: &std::fs::File) -> Option<std::ffi::OsString> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_NAME_OPENED, VOLUME_NAME_NONE};
    final_path(file, FILE_NAME_OPENED | VOLUME_NAME_NONE)
}

/// Opens what has the plain name `name` in the open `folder`, with delete access and `access`: a link as the link, and
/// with `only_a_file` no folder. Others may do with it what they like meanwhile.
#[cfg(windows)]
pub(super) fn open_below(
    folder: &std::fs::File,
    name: &OsStr,
    access: u32,
    only_a_file: bool,
) -> std::io::Result<std::fs::File> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    // the same declarations as the writer's (`open_for_delete_only`): one extern function, one signature
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *mut u16,
    }
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: *mut c_void,
        name: *mut UnicodeString,
        attributes: u32,
        descriptor: *mut c_void,
        quality: *mut c_void,
    }
    #[repr(C)]
    struct IoStatus {
        status: isize,
        information: usize,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtOpenFile(
            handle: *mut *mut c_void,
            access: u32,
            attributes: *mut ObjectAttributes,
            status: *mut IoStatus,
            share: u32,
            options: u32,
        ) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }
    const DELETE: u32 = 0x0001_0000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const CASE_INSENSITIVE: u32 = 0x40;
    const SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
    const NON_DIRECTORY_FILE: u32 = 0x40;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let mut wide: Vec<u16> = name.encode_wide().collect();
    let bytes = u16::try_from(wide.len() * 2).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut unicode = UnicodeString { length: bytes, maximum: bytes, buffer: wide.as_mut_ptr() };
    let mut attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root: folder.as_raw_handle(),
        name: &mut unicode,
        attributes: CASE_INSENSITIVE,
        descriptor: std::ptr::null_mut(),
        quality: std::ptr::null_mut(),
    };
    let options = OPEN_REPARSE_POINT | SYNCHRONOUS_IO_NONALERT | if only_a_file { NON_DIRECTORY_FILE } else { 0 };
    let access = DELETE | SYNCHRONIZE | access;
    let mut status = IoStatus { status: 0, information: 0 };
    let mut handle: *mut c_void = std::ptr::null_mut();
    // SAFETY: every pointer is to a live local or to the folder's open handle.
    let answer = unsafe { NtOpenFile(&mut handle, access, &mut attributes, &mut status, 7, options) };
    if answer < 0 {
        // SAFETY: a number that the call above gave.
        let error = unsafe { RtlNtStatusToDosError(answer) };
        return Err(std::io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: `NtOpenFile` returned the handle, and nobody else has it.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

/// A file or a link inside a pinned folder, by the kind its listing gave.
#[cfg(windows)]
fn remove_kind(path: &Path, kind: Kind, rel: &str, notes: &mut Notes) -> bool {
    let target = wide(path);
    let removed = match kind {
        Kind::Link => std::fs::remove_file(&target).or_else(|first| std::fs::remove_dir(&target).map_err(|_| first)),
        _ => remove_file(&target),
    };
    match removed {
        Ok(()) => true,
        Err(error) if crate::not_there::is_absent(&error) => true,
        Err(error) => {
            notes.add(format!("{rel} could not be removed ({}) and was left as it is", reason(&error)));
            false
        }
    }
}

/// A file, its read-only mark cleared first.
#[cfg(windows)]
fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            clear_readonly(path);
            std::fs::remove_file(path).map_err(|_| first)
        }
    }
}

fn shown(workdir: &Path, path: &Path) -> String {
    path.strip_prefix(workdir).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// An operating-system error in words for the user, without its number.
pub(super) fn reason(error: &std::io::Error) -> String {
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

/// `path` as Windows takes it literally: with the `\\?\` prefix, which it does not rewrite (a trailing dot or space of a
/// name is not dropped, `x.` is not `x`). Other systems have no such rewriting.
fn wide(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy().replace('/', "\\");
        if text.starts_with("\\\\?\\") || text.starts_with("\\\\") || !path.is_absolute() {
            return PathBuf::from(text);
        }
        PathBuf::from(format!("\\\\?\\{text}"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// `part` of `folder` is there under exactly this spelling, or not there at all. A name that the disk answers to but
/// lists under another spelling (capitals, an 8.3 short name) is another file's, and is refused.
fn spelled_exactly(listings: &mut Listings, folder: &Path, part: &OsStr, rel: &str) -> Result<(), String> {
    let found = std::fs::symlink_metadata(wide(&folder.join(part)));
    match found {
        Err(error) if crate::not_there::is_absent(&error) => {
            return Ok(());
        }
        // an answer other than "there" or "not there" is for the caller of the look that follows
        Err(_) => return Ok(()),
        Ok(_) => {}
    }
    if !listings.contains_key(folder) {
        let names: HashSet<OsString> = match std::fs::read_dir(wide(folder)) {
            Ok(entries) => entries.flatten().map(|entry| entry.file_name()).collect(),
            Err(error) => {
                return Err(format!(
                    "{rel} was left as it is ({} could not be listed: {})",
                    folder.display(),
                    reason(&error)
                ));
            }
        };
        listings.insert(folder.to_path_buf(), names);
    }
    if listings[folder].contains(part) {
        Ok(())
    } else {
        let part = part.to_string_lossy();
        Err(format!("{rel} was left as it is ({part} is spelled differently on the disk, so it may be another file)"))
    }
}

#[cfg(all(test, windows))]
mod pin_tests {
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    const BACKUP: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
    const REPARSE: u32 = 0x0020_0000; // FILE_FLAG_OPEN_REPARSE_POINT

    fn hold(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3) // read | write, no delete
            .custom_flags(BACKUP | REPARSE)
            .open(path)
    }

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The claim the folder pin rests on: while a folder is open without delete sharing, neither it nor any folder above
    /// it can be renamed or removed by another handle, so none of them can be put aside and replaced by a junction.
    #[test]
    fn a_held_folder_pins_itself_and_every_folder_above_it() {
        let base = std::env::temp_dir().join(format!("simplegit-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (top, mid, leaf) = (base.join("top"), base.join("top/mid"), base.join("top/mid/leaf"));
        let outside = base.join("outside");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let held = hold(&leaf).expect("open the leaf");
        assert!(held.metadata().unwrap().is_dir(), "a folder, not a link");
        for (what, folder) in [("the held folder", &leaf), ("its parent", &mid), ("its parent's parent", &top)] {
            let moved = base.join(format!("moved-{}", what.len()));
            assert!(std::fs::rename(folder, &moved).is_err(), "{what} can be renamed while the leaf is held");
            assert!(std::fs::remove_dir(folder).is_err(), "{what} can be removed while the leaf is held");
            assert!(!moved.exists());
        }
        // and nothing can take their place
        assert!(
            !junction(&base.join("top/mid/leaf"), &outside) || std::fs::read_dir(&outside).unwrap().next().is_none()
        );
        assert!(std::fs::symlink_metadata(&leaf).unwrap().is_dir(), "still a plain folder");
        drop(held);
        assert!(std::fs::rename(&leaf, base.join("moved-after")).is_ok(), "released: it can be renamed again");
        let _ = std::fs::remove_dir_all(&base);
    }

    fn folder_of_files(base: &Path, name: &str, files: usize) -> std::path::PathBuf {
        let root = base.join(name);
        std::fs::create_dir_all(root.join("ign/sub")).unwrap();
        for i in 0..files {
            std::fs::write(root.join(format!("ign/f{i}.txt")), "x\n").unwrap();
        }
        std::fs::write(root.join("ign/sub/inner.txt"), "x\n").unwrap();
        root
    }

    /// The parallel removal of a big held folder and the serial one (a hook set, which makes the walk run in order)
    /// give the same answer and the same notes, including for a file another program holds open.
    #[test]
    fn a_big_folder_is_removed_in_parallel_with_the_serial_walks_answer() {
        let base = std::env::temp_dir().join(format!("simplegit-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut answers = Vec::new();
        for serial in [false, true] {
            let root = folder_of_files(&base, if serial { "serial" } else { "parallel" }, 1500);
            // two files held open without delete sharing: they cannot be removed, and the notes say so
            let held: Vec<_> = [7usize, 1203]
                .iter()
                .map(|n| {
                    std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(3)
                        .open(root.join(format!("ign/f{n}.txt")))
                        .unwrap()
                })
                .collect();
            if serial {
                super::super::set_failpoint(Some(Box::new(|_| None)));
            }
            let out = super::remove_untracked(&root, &["ign".to_string()]);
            super::super::set_failpoint(None);
            drop(held);
            let left = std::fs::read_dir(root.join("ign")).unwrap().count();
            answers.push((out.removed, out.notices, left));
            let _ = std::fs::remove_dir_all(&root);
        }
        assert!(answers[0].0.is_empty(), "a folder with held files is not reported removed: {:?}", answers[0]);
        assert_eq!(answers[0], answers[1], "parallel and serial answer alike");
        assert!(answers[0].1.iter().any(|note| note.contains("ign/f7.txt")), "{:?}", answers[0].1);
        // two held files and the folder `sub` (emptied, then left only because its parent could not go)
        assert_eq!(answers[0].2, 2, "only the held files stay (sub was emptied and removed)");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// While a big folder is emptied in parallel it cannot be moved, and nothing outside is touched.
    #[test]
    fn a_big_folder_cannot_be_swapped_while_workers_empty_it() {
        let base = std::env::temp_dir().join(format!("simplegit-parswap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = folder_of_files(&base, "work", 6000);
        let outside = base.join("outside");
        std::fs::create_dir_all(outside.join("ign")).unwrap();
        std::fs::write(outside.join("ign/keep.txt"), "keep").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let entered = std::sync::atomic::AtomicBool::new(false);
        let (renamed, out) = std::thread::scope(|scope| {
            let attacker = scope.spawn(|| {
                // only once the walk is inside the folder: a file of it is gone (deletes happen only while it is held)
                while !entered.load(std::sync::atomic::Ordering::Relaxed) {
                    if !root.join("ign/f0.txt").exists() || !root.join("ign/f5999.txt").exists() {
                        break;
                    }
                    std::thread::yield_now();
                }
                let mut renamed = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let away = root.join("ign.away");
                    if std::fs::rename(root.join("ign"), &away).is_ok() {
                        renamed += 1;
                        // put it back so the removal can go on
                        let _ = std::fs::rename(&away, root.join("ign"));
                    }
                }
                renamed
            });
            let out = super::remove_untracked(&root, &["ign".to_string()]);
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            entered.store(true, std::sync::atomic::Ordering::Relaxed);
            (attacker.join().unwrap(), out)
        });
        // From the first delete on the folder is held, so it cannot be renamed. The one legitimate win is the instant
        // between dropping the hold and `remove_dir` of the then empty folder: that is why one rename is allowed.
        assert!(renamed <= 1, "the held folder was renamed {renamed} times while it was emptied");
        let away = root.join("ign.away");
        if away.exists() {
            assert!(std::fs::read_dir(&away).unwrap().next().is_none(), "a renamed folder was left with files in it");
        }
        assert!(outside.join("ign/keep.txt").exists(), "nothing outside was touched");
        assert!(out.removed.contains(&"ign".to_string()) || !out.notices.is_empty(), "{out:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// L2: on a file system other than NTFS the pinned walk is not used. Every folder is emptied by the per-entry checks
    /// (the Unix walk), with the same answer, and a junction inside is removed as a link, never entered.
    #[test]
    fn a_file_system_other_than_ntfs_gets_the_per_entry_checks() {
        let base = std::env::temp_dir().join(format!("simplegit-fsname-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "x\n").unwrap();
        let mut answers = Vec::new();
        for name in ["ReFS", "NTFS", "FAT32"] {
            let root = folder_of_files(&base, name, 300);
            let linked = junction(&root.join("ign/sub/link"), &outside);
            super::FILE_SYSTEM.with(|slot| *slot.borrow_mut() = Some(name.to_string()));
            super::CHECKED_WALKS.with(|count| count.set(0));
            let out = super::remove_untracked(&root, &["ign".to_string()]);
            let checked = super::CHECKED_WALKS.with(std::cell::Cell::get);
            super::FILE_SYSTEM.with(|slot| *slot.borrow_mut() = None);
            assert_eq!(out.removed, vec!["ign".to_string()], "{name}: {out:?}");
            assert!(!root.join("ign").exists(), "{name}: the folder is gone");
            assert!(
                outside.join("keep.txt").exists(),
                "{name}: nothing behind the junction (made: {linked}) was touched"
            );
            if name == "NTFS" {
                assert_eq!(checked, 0, "NTFS: the pinned walk");
            } else {
                assert_eq!(checked, 2, "{name}: ign and ign/sub by the per-entry checks");
            }
            answers.push((out.removed, out.notices));
            let _ = std::fs::remove_dir_all(&root);
        }
        assert!(answers.windows(2).all(|pair| pair[0] == pair[1]), "{answers:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// S3 F4: with the relative deletes on, the pinned walk deletes the files and links of each held folder by their
    /// names below it, with the answer of the deletes by full path: everything gone (read-only files too, in parallel
    /// chunks and one by one), a junction removed as a link and nothing behind it touched; a file another program holds
    /// open is not deleted, and its note is the one the delete by path gives.
    #[test]
    fn the_relative_deletes_give_the_answer_of_the_deletes_by_path() {
        use std::sync::atomic::Ordering;
        let base = std::env::temp_dir().join(format!("simplegit-reldel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "x\n").unwrap();
        let mut answers = Vec::new();
        for relative in [false, true] {
            let root = folder_of_files(&base, if relative { "relative" } else { "by-path" }, 300);
            for path in [root.join("ign/f3.txt"), root.join("ign/f250.txt"), root.join("ign/sub/inner.txt")] {
                let mut permissions = std::fs::metadata(&path).unwrap().permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(&path, permissions).unwrap();
            }
            let linked = junction(&root.join("ign/sub/link"), &outside);
            let holder = std::fs::OpenOptions::new().read(true).share_mode(1).open(root.join("ign/f9.txt")).unwrap();
            super::FILE_SYSTEM.with(|slot| *slot.borrow_mut() = Some("NTFS".to_string()));
            super::RELATIVE.with(|slot| slot.set(Some(relative)));
            let before = super::RELATIVE_DONE.load(Ordering::Relaxed);
            let out = super::remove_untracked(&root, &["ign".to_string()]);
            let done = super::RELATIVE_DONE.load(Ordering::Relaxed) - before;
            super::RELATIVE.with(|slot| slot.set(None));
            super::FILE_SYSTEM.with(|slot| *slot.borrow_mut() = None);
            drop(holder);
            assert!(root.join("ign/f9.txt").exists(), "relative {relative}: the held file stays");
            assert_eq!(std::fs::read_dir(root.join("ign")).unwrap().count(), 1, "relative {relative}: only it is left");
            assert!(outside.join("keep.txt").exists(), "relative {relative}: nothing behind the junction ({linked})");
            if relative {
                assert!(done >= 300, "relative: {done} entries deleted by name below the held folder");
            } else {
                assert_eq!(done, 0, "by path: no relative delete");
            }
            let notices: Vec<String> =
                out.notices.iter().map(|n| n.replace(root.to_str().unwrap(), "<root>")).collect();
            answers.push((out.removed, notices));
            let _ = std::fs::remove_dir_all(&root);
        }
        assert_eq!(answers[0], answers[1], "the same answer and notes");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The working folder's own file system is read from a handle of it (the test machine's temporary folder is NTFS
    /// or ReFS; anything else is told).
    #[test]
    fn the_file_system_name_is_read_from_the_folder() {
        let name = super::file_system_name(&std::env::temp_dir()).expect("a name");
        assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric()), "{name:?}");
        eprintln!("EVIDENCE|file-system|temporary folder: {name}");
    }
}
