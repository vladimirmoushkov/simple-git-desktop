//! What a making of a worktree that was killed leaves, by this engine or by Git: how it is found, and how it is removed.
//!
//! **What counts.** A folder in `worktrees` of the Git folder with Git's mark of a making (`locked` holds "initializing") and
//! without an index. With an index the making was over but for the mark: "Unlock" is enough then, and the removal of any
//! worktree applies. (It is also what a person has who locked a worktree with that word.) Neither the list of the
//! worktrees nor `HEAD` is asked: at the first steps neither has it.
//!
//! **Who made it.** This engine leaves a record beside the mark ([`begin`], [`Making::end`]) with its process, the folder and the
//! branch. A process that is gone is the proof that nobody makes it any more. Without a proof (Git's, another computer's) the
//! person has to say so, and nothing in the two folders may have changed for ten minutes.
//!
//! **The order** ([`Git::remove_half_made_worktree`]): the files are counted, a note says where the folder will be, the
//! folder is set aside with one rename and counted again, the registration is renamed out of `worktrees` (from there on the
//! worktree is gone), both are deleted; a stop there leaves what [`leftovers`] finds. A stop before leaves the mark and the note, and the next removal puts the folder back
//! and begins again. What is new since the person's yes puts everything back too. The branch stays.
//!
//! No link is followed. A folder whose `.git` file does not lead to the registration is somebody else's and stays.

use super::kept_modules;
use super::leftovers::{self, Note};
use super::worktree_guard::AsWritten;
use super::{failpoint, lock_file, lock_owner};
use crate::Git;
use crate::links::is_link;
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use crate::set_aside::{self, LostFile, LostFiles};
use anyhow::Result;
use git2::Repository;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

const OP: &str = "remove a half-made worktree";
/// Git's mark, and what it holds while a worktree is made.
const LOCKED: &str = "locked";
const INITIALIZING: &[u8] = b"initializing";
/// This engine's record of a making.
const RECORD: &str = "sgd-making";
/// So long nothing may have changed where nobody can tell whether a process still makes the worktree.
const QUIET: Duration = Duration::from_secs(600);

/// What a [`HalfMadeWorktree`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfMadeKind {
    /// A worktree whose making was stopped.
    Worktree,
    /// What a removal that was stopped at its end left: nobody needs it, and the removal deletes it without a question.
    Leftover,
    /// A folder that a removal set aside, and nothing proves that it was finished. It is only named: `folder` can hold work.
    Unproven,
}

/// A worktree whose making was stopped, or what a removal left in the Git folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfMadeWorktree {
    pub kind: HalfMadeKind,
    /// The name of its registration, or of what is left in the Git folder, which the calls about it take.
    pub id: String,
    /// The folder that was made for it, when that is known. It can be gone, or somebody else's by now.
    pub folder: Option<PathBuf>,
    /// The branch it was made for, when that is known. It stays.
    pub branch: Option<String>,
    /// The process that made it is gone. Otherwise only the person can say that no program is making it.
    pub is_abandoned: bool,
}

/// Why [`Git::remove_half_made_worktree`] changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HalfMadeRefusal {
    /// There is no half-made worktree of this name (any more).
    Gone,
    /// It is complete but for its mark: unlocked it is a worktree like any other.
    Finished,
    /// A program is making it now.
    BeingMade,
    /// Something in it changed in the last ten minutes, and nobody can tell whether a program is still making it.
    ChangedJustNow,
    /// The person has to say that no program is making it.
    NotConfirmed,
    /// These files would be lost and were not confirmed.
    MoreLost(Vec<String>),
    /// A folder that an earlier removal set aside, without a proof that nobody needs it ([`HalfMadeKind::Unproven`]).
    Unproven(PathBuf),
}

impl std::fmt::Display for HalfMadeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HalfMadeRefusal::Gone => write!(f, "There is no such unfinished worktree any more."),
            HalfMadeRefusal::Finished => {
                write!(f, "This worktree is complete. Unlock it: then it can be used, or removed like any other.")
            }
            HalfMadeRefusal::BeingMade => write!(f, "This worktree is being created right now."),
            HalfMadeRefusal::ChangedJustNow => write!(
                f,
                "Something in this worktree changed in the last ten minutes, so another program may still be creating it. \
                 Try again later."
            ),
            HalfMadeRefusal::NotConfirmed => {
                write!(f, "It cannot be told whether another program is still creating this worktree.")
            }
            HalfMadeRefusal::MoreLost(files) => {
                let files: Vec<&str> = files.iter().map(String::as_str).collect();
                write!(f, "This would be lost without your consent: {}.", set_aside::named(&files))
            }
            HalfMadeRefusal::Unproven(folder) => write!(
                f,
                "{} is a folder that an earlier removal moved there and did not finish. It may hold work that is nowhere \
                 else. Look into it, then delete it yourself.",
                folder.display()
            ),
        }?;
        write!(f, " Nothing was changed.")
    }
}

impl std::error::Error for HalfMadeRefusal {}

/// The refusal in an error of these calls.
pub fn half_made_refusal(error: &anyhow::Error) -> Option<&HalfMadeRefusal> {
    error.downcast_ref::<HalfMadeRefusal>()
}

// ------------------------------------------------------------------------------------------------------ the record

/// The registrations that this process is making now.
static MAKING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn making() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    MAKING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// (the repository can be open by another path than the one the worktree is made from)
fn real(admin: &Path) -> PathBuf {
    std::fs::canonicalize(admin).unwrap_or_else(|_| admin.to_path_buf())
}

/// A making of a worktree by this process.
pub(crate) struct Making {
    admin: PathBuf,
    record: PathBuf,
}

/// Leaves the record in the new registration `admin`, before Git's mark is there.
pub(crate) fn begin(admin: &Path, folder: &str, branch: &str) -> std::io::Result<Making> {
    making().push(real(admin));
    let making = Making { admin: real(admin), record: admin.join(RECORD) };
    let text = format!("{}folder {folder}\nbranch {branch}\n", lock_owner::mark());
    lock_file::write_whole(&admin.join(RECORD), text.as_bytes(), None)?;
    Ok(making)
}

impl Making {
    /// The worktree is whole and its mark is gone. (A record without the mark says nothing.)
    pub(crate) fn end(self) {
        let _ = std::fs::remove_file(&self.record);
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        making().retain(|admin| *admin != self.admin);
    }
}

/// None: it is not there or cannot be read. Then the person is asked who makes the worktree, and what the record knew is not
/// known.
fn record_of(admin: &Path) -> Option<String> {
    std::fs::read_to_string(admin.join(RECORD)).ok()
}

/// `key value` lines; a value can hold anything but a line end.
fn line<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
}

enum Maker {
    Gone,
    Running,
    Unknown,
}

fn maker(admin: &Path) -> Maker {
    if making().contains(&real(admin)) {
        return Maker::Running;
    }
    match record_of(admin) {
        Some(text) if lock_owner::mark_is_left(&text, admin) => Maker::Gone,
        Some(text) if lock_owner::mark_lives(&text) => Maker::Running,
        _ => Maker::Unknown,
    }
}

thread_local! {
    static NEEDED_QUIET: std::cell::Cell<Duration> = const { std::cell::Cell::new(QUIET) };
}

/// Test support: how long nothing may have changed, on this thread.
#[doc(hidden)]
pub fn set_needed_quiet(needed: Option<Duration>) {
    NEEDED_QUIET.with(|slot| slot.set(needed.unwrap_or(QUIET)));
}

/// Whether the time of a change is long enough ago. One in the future (another computer's clock) or one that cannot be read is
/// not.
fn is_long_ago(meta: std::io::Result<std::fs::Metadata>) -> bool {
    let time = meta.and_then(|meta| meta.modified()).ok();
    time.and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_some_and(|age| age >= NEEDED_QUIET.with(std::cell::Cell::get))
}

/// Whether nothing at or below `folder` changed lately. `itself`: the folder's own time counts too.
fn is_quiet(folder: &Path, itself: bool) -> bool {
    let mut folders = vec![folder.to_path_buf()];
    if itself && !is_long_ago(folder.symlink_metadata()) {
        return false;
    }
    while let Some(at) = folders.pop() {
        let Ok(entries) = set_aside::entries(&at) else { return false };
        for (path, meta) in entries {
            if meta.is_dir() && !is_link(&meta) {
                folders.push(path);
            }
            if !is_long_ago(Ok(meta)) {
                return false;
            }
        }
    }
    true
}

// ----------------------------------------------------------------------------------------------------- the finding

/// Whether the registration is one of a making that was not finished. `Err`: it is complete but for the mark.
fn is_half_made(admin: &Path) -> std::result::Result<bool, HalfMadeRefusal> {
    // (all that a whole worktree costs here is one name that is not there)
    if !crate::plain_file::read(&admin.join(LOCKED)).is_ok_and(|text| text.trim_ascii() == INITIALIZING) {
        return Ok(false);
    }
    match admin.join("index").symlink_metadata() {
        Ok(_) => Err(HalfMadeRefusal::Finished),
        Err(_) => Ok(true),
    }
}

/// Whether [`Git::remove_half_made_worktree`] takes the worktree of this registration.
pub(crate) fn is_found(admin: &Path) -> bool {
    matches!(is_half_made(admin), Ok(true))
}

/// The path that a file of the registration names, from its first line.
fn path_in(file: &Path, prefix: &[u8], suffix: &str, relative_to: &Path) -> Option<PathBuf> {
    let text = crate::plain_file::read(file).ok()?;
    let line = text.split(|byte| *byte == b'\n').next()?.trim_ascii_end();
    let path = crate::paths::from_bytes(line.strip_prefix(prefix)?)?;
    let path = if path.is_absolute() { path } else { relative_to.join(path) };
    let path = if suffix.is_empty() { path } else { path.parent().filter(|_| path.ends_with(suffix))?.to_path_buf() };
    (!line.is_empty()).then(|| crate::process::full_path(path))
}

/// Whether the `.git` file of `folder` leads to the registration `admin`. None: it has none, or an empty one, which a
/// making leaves that was stopped just there.
fn leads_here(folder: &Path, admin: &Path) -> Option<bool> {
    let file = folder.join(".git");
    match file.symlink_metadata() {
        Err(error) if crate::not_there::is_missing(&error) => return None,
        Ok(meta) if meta.is_file() && meta.len() == 0 => return None,
        _ => {}
    }
    let there = path_in(&file, b"gitdir: ", "", folder).and_then(|to| std::fs::canonicalize(to).ok());
    Some(there.is_some() && there == std::fs::canonicalize(admin).ok())
}

/// Where the folder of the registration is: as it says itself, else as our record says, else beside one of the other
/// checkouts under the name of the registration, when it leads here.
fn folder_of(common: &Path, admin: &Path) -> Option<PathBuf> {
    let recorded = || {
        let text = record_of(admin)?;
        line(&text, "folder").map(PathBuf::from).filter(|folder| folder.is_absolute())
    };
    let beside = || {
        let others = std::fs::read_dir(admin.parent()?).ok()?.flatten();
        let others = others.filter_map(|other| path_in(&other.path().join("gitdir"), b"", ".git", &other.path()));
        let mut places: Vec<PathBuf> = others
            .chain(common.parent().map(Path::to_path_buf))
            .filter_map(|at| Some(at.parent()?.to_path_buf()))
            .collect();
        places.sort();
        places.dedup();
        let id = admin.file_name()?;
        places.into_iter().map(|place| place.join(id)).find(|folder| leads_here(folder, admin) == Some(true))
    };
    path_in(&admin.join("gitdir"), b"", ".git", admin).or_else(recorded).or_else(beside)
}

fn branch_of(admin: &Path) -> Option<String> {
    let head = crate::plain_file::read(&admin.join("HEAD")).ok().and_then(|text| String::from_utf8(text).ok());
    let head = head.as_deref().and_then(|text| text.trim_end().strip_prefix("ref: ")).map(str::to_string);
    let recorded = || {
        let text = record_of(admin)?;
        line(&text, "branch").map(str::to_string)
    };
    let full = head.or_else(recorded)?;
    full.strip_prefix("refs/heads/").map(str::to_string)
}

/// The folder set aside by a removal that was stopped, when it is there. Only a name that such a removal gives is followed.
fn set_aside_before(common: &Path, admin: &Path) -> Result<Option<PathBuf>> {
    let note = Note::read(admin).map_err(not_seen)?;
    Ok(note.map(|note| note.place(common).map_err(not_seen)).transpose()?.flatten())
}

/// What becomes of the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fate {
    /// It is the worktree's, or empty: it is deleted.
    Goes,
    Stays(&'static str),
    NotThere,
}

fn fate(folder: &Path, admin: &Path, common: &Path) -> Result<Fate> {
    let meta = match folder.symlink_metadata() {
        Err(error) if crate::not_there::is_missing(&error) => return Ok(Fate::NotThere),
        Err(error) => return Err(not_seen((folder.to_path_buf(), error))),
        Ok(meta) => meta,
    };
    if is_link(&meta) {
        return Ok(Fate::Stays("it is a link"));
    }
    if !meta.is_dir() {
        return Ok(Fate::Stays("it is a file"));
    }
    let resolved = std::fs::canonicalize(folder).map_err(|error| not_seen((folder.to_path_buf(), error)))?;
    if std::fs::canonicalize(common).is_ok_and(|common| common.starts_with(resolved)) {
        return Ok(Fate::Stays("the repository is in it"));
    }
    Ok(match leads_here(folder, admin) {
        Some(true) => Fate::Goes,
        Some(false) => Fate::Stays("its .git does not lead to this worktree"),
        None if files_of(folder)?.is_empty() => Fate::Goes,
        None => Fate::Stays("it has files and no .git file that leads to this worktree"),
    })
}

fn refused(text: impl std::fmt::Display) -> anyhow::Error {
    unsupported_error(OP, format!("{text}; nothing was changed"))
}

fn not_seen((path, error): set_aside::NotSeen) -> anyhow::Error {
    refused(format!("{} could not be looked at ({error})", path.display()))
}

/// Whether `name` is the one under which this engine writes the `.git` file before it is moved to its place
/// (`lock_file::write_whole`), where a kill leaves it.
fn is_our_unfinished_git_file(name: &Path) -> bool {
    let numbers = name.to_str().and_then(|name| name.strip_prefix(".git.sgd-")).and_then(|rest| rest.split_once('-'));
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    numbers.is_some_and(|(process, number)| is_number(process) && is_number(number))
}

/// The files of the folder but for its own `.git`, by their paths from it.
fn files_of(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files = set_aside::files_in(folder).map_err(not_seen)?;
    files.retain(|file| file != Path::new(".git") && !is_our_unfinished_git_file(file));
    Ok(files)
}

/// The files that the checkout did not write as they are: every one before there was a `HEAD`, since no checkout had begun;
/// then those that are not what the commit has there, by the rules of the status for line ends, encodings and Git LFS.
/// `now`: where the folder is.
fn lost_in(git: &Git, common: &Path, admin: &Path, now: &Path) -> Result<LostFiles> {
    let files = files_of(now)?;
    let all = || as_they_stand(now, &files);
    if files.is_empty() || admin.join("HEAD").symlink_metadata().is_err() {
        return Ok(all());
    }
    let cannot = |error: git2::Error| refused(format!("the repository cannot be read ({})", error.message()));
    git.activate_search_paths().map_err(|decline| refused(decline.reason()))?;
    let mut repo = crate::native::open_without_folder(common).map_err(cannot)?;
    repo.set_workdir(now, false).map_err(cannot)?;
    let Some(tree) = tree_of(&repo, admin) else { return Ok(all()) };
    let mut index = Format::of(&repo).and_then(Format::new_index).map_err(cannot)?;
    index.read_tree(&tree).map_err(cannot)?;
    let composes = repo.config().is_ok_and(|config| crate::same_names::composes(&config));
    let look = AsWritten::new(git, &repo, &index, OP, &crate::Cancel::new())?;
    let mut lost = Vec::new();
    for file in &files {
        let shown = set_aside::shown(file);
        // (a name that is no text is in no entry that could be compared here)
        let entry = file.to_str().and_then(|_| {
            let name = if composes { crate::same_names::composed(&shown) } else { shown.as_str().into() };
            index.get_path(Path::new(&*name), 0)
        });
        let is_written = match &entry {
            Some(entry) => look.holds(std::str::from_utf8(&entry.path).unwrap_or(&shown), (entry.id, entry.mode))?,
            None => false,
        };
        if !is_written {
            lost.push(LostFile::at(&now.join(file), shown));
        }
    }
    Ok(LostFiles(lost))
}

fn as_they_stand(folder: &Path, files: &[PathBuf]) -> LostFiles {
    LostFiles(files.iter().map(|file| LostFile::at(&folder.join(file), set_aside::shown(file))).collect())
}

/// The files of the commit that the registration's `HEAD` names.
fn tree_of<'a>(repo: &'a Repository, admin: &Path) -> Option<git2::Tree<'a>> {
    let head = String::from_utf8(crate::plain_file::read(&admin.join("HEAD")).ok()?).ok()?;
    let head = head.trim_end();
    let id = match head.strip_prefix("ref: ") {
        Some(name) => repo.find_reference(name).ok()?.peel_to_commit().ok()?.id(),
        None => Format::of(repo).ok()?.parse(head).ok()?,
    };
    repo.find_commit(id).ok()?.tree().ok()
}

/// What an earlier removal left under the name `id`, unless that is a worktree's.
fn leftover(common: &Path, id: &str) -> Result<Option<leftovers::Leftover>> {
    if !leftovers::is_one(id) || common.join("worktrees").join(id).symlink_metadata().is_ok() {
        return Ok(None);
    }
    let left = leftovers::found(common).into_iter().find(|left| left.name == id);
    left.map(Some).ok_or_else(|| HalfMadeRefusal::Gone.into())
}

/// The registration `id`, which is one name in `worktrees` and no link.
fn registration(common: &Path, id: &str) -> Result<PathBuf> {
    let is_a_name =
        matches!(Path::new(id).components().collect::<Vec<_>>()[..], [Component::Normal(name)] if name == id);
    let admin = common.join("worktrees").join(id);
    let is_folder = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir() && !is_link(&meta));
    if !is_a_name || !is_folder(&admin) || !is_folder(&common.join("worktrees")) {
        return Err(HalfMadeRefusal::Gone.into());
    }
    match is_half_made(&admin) {
        Ok(true) => Ok(admin),
        Ok(false) => Err(HalfMadeRefusal::Gone.into()),
        Err(why) => Err(why.into()),
    }
}

// ------------------------------------------------------------------------------------------------------ the calls

fn step(name: &str) -> Result<()> {
    failpoint(name).map_err(|error| git_error(format!("fatal: {error}"), 128))
}

/// What a removal has done so far.
struct Begun<'a> {
    admin: &'a Path,
    /// `index.lock` of the registration is ours.
    locked: bool,
    noted: bool,
    /// The folder and where it is now.
    aside: Option<(&'a Path, PathBuf)>,
}

impl Begun<'_> {
    /// Takes back what was done. The refusal stays one when everything is as it was.
    fn undo_after(self, error: anyhow::Error) -> anyhow::Error {
        let stays = self.aside.as_ref().and_then(|(folder, aside)| {
            let why = set_aside::put_back(aside, folder).err()?;
            Some(format!(
                "The worktree was not removed. Its folder is whole, but it is still at {} ({why}). Move away what is at {}, \
                 then remove the worktree again: that puts the folder back first.",
                aside.display(),
                folder.display()
            ))
        });
        if self.noted && stays.is_none() {
            Note::remove(self.admin);
        }
        if self.locked {
            let _ = std::fs::remove_file(self.admin.join("index.lock"));
        }
        match stays {
            Some(stays) => git_error(format!("{error:#}\n{stays}"), 1),
            None => error,
        }
    }
}

impl Git {
    /// The worktrees whose making was stopped, also those that no list of worktrees shows, and what removals that were
    /// stopped left in the Git folder. It costs one look into the Git folder, one into `worktrees` and one for each worktree
    /// there.
    pub fn half_made_worktrees(&self, location: &RepositoryLocation) -> Result<Vec<HalfMadeWorktree>> {
        let common = &location.common_directory;
        let entries = match std::fs::read_dir(common.join("worktrees")) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(not_seen((common.join("worktrees"), error))),
        };
        let mut found = Vec::new();
        for entry in entries.into_iter().flatten().flatten() {
            let admin = entry.path();
            let Ok(id) = entry.file_name().into_string() else { continue };
            if !is_found(&admin) {
                continue;
            }
            let is_abandoned = match maker(&admin) {
                Maker::Gone => true,
                Maker::Running => continue,
                // (one that Git is making at this moment)
                Maker::Unknown if !is_quiet(&admin, false) => continue,
                Maker::Unknown => false,
            };
            found.push(HalfMadeWorktree {
                kind: HalfMadeKind::Worktree,
                folder: folder_of(common, &admin),
                branch: branch_of(&admin),
                id,
                is_abandoned,
            });
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found.extend(leftovers::found(common).into_iter().map(|left| HalfMadeWorktree {
            kind: if left.is_proven { HalfMadeKind::Leftover } else { HalfMadeKind::Unproven },
            id: left.name,
            folder: Some(left.folder),
            branch: None,
            is_abandoned: left.is_proven,
        }));
        Ok(found)
    }

    /// The files that would go for good with the half-made worktree `id`: those that are not complete, were changed, or are
    /// no files of its commit. Ignored files count too. Nothing of a folder that stays is named.
    pub fn lost_with_half_made_worktree(&self, location: &RepositoryLocation, id: &str) -> Result<LostFiles> {
        let common = &location.common_directory;
        if let Some(left) = leftover(common, id)? {
            let files =
                if left.is_proven { Vec::new() } else { set_aside::files_in(&left.folder).map_err(not_seen)? };
            return Ok(as_they_stand(&left.folder, &files));
        }
        let admin = registration(common, id)?;
        let folder = folder_of(common, &admin);
        let now = set_aside_before(common, &admin)?.or(folder);
        match now {
            Some(now) if fate(&now, &admin, common)? == Fate::Goes => lost_in(self, common, &admin, &now),
            _ => Ok(LostFiles::default()),
        }
    }

    /// Removes the half-made worktree `id`. `confirmed`: what [`Git::lost_with_half_made_worktree`] found and the person
    /// agreed to: a file that is not in it, or was written again since, is not deleted. `nobody_makes_it`: the person said that no program is making it; needed where
    /// [`HalfMadeWorktree::is_abandoned`] is false. The answer is what they should know afterwards. An error with a
    /// [`HalfMadeRefusal`] changed nothing.
    pub fn remove_half_made_worktree(
        &self,
        location: &RepositoryLocation,
        id: &str,
        confirmed: &LostFiles,
        nobody_makes_it: bool,
    ) -> Result<Vec<String>> {
        self.in_write_lock(location, crate::WriteKind::RemoveWorktree, &crate::Cancel::new(), None, || {
            self.remove_half_made(location, id, confirmed, nobody_makes_it)
        })
    }

    fn remove_half_made(
        &self,
        location: &RepositoryLocation,
        id: &str,
        confirmed: &LostFiles,
        nobody_makes_it: bool,
    ) -> Result<Vec<String>> {
        let common = &super::resolved_folder(&location.common_directory);
        if let Some(left) = leftover(common, id)? {
            if !left.is_proven {
                return Err(HalfMadeRefusal::Unproven(left.folder).into());
            }
            self.release_readers(location);
            return Ok(leftovers::clean(common));
        }
        let admin = &registration(common, id)?;
        if let Some(reason) = kept_modules::reason(admin) {
            return Err(refused(reason));
        }
        let folder = folder_of(common, admin);
        let branch = branch_of(admin);
        // 1. nobody makes it
        let stopped = set_aside_before(common, admin)?;
        match maker(admin) {
            Maker::Gone => {}
            Maker::Running => return Err(HalfMadeRefusal::BeingMade.into()),
            Maker::Unknown => {
                let there = stopped.as_ref().or(folder.as_ref()).filter(|at| at.symlink_metadata().is_ok());
                if !is_quiet(admin, false) || there.is_some_and(|at| !is_quiet(at, true)) {
                    return Err(HalfMadeRefusal::ChangedJustNow.into());
                }
                if !nobody_makes_it {
                    return Err(HalfMadeRefusal::NotConfirmed.into());
                }
            }
        }
        self.release_readers(location);
        // 2. an earlier removal that was stopped: its folder goes back, and it all begins again
        if let (Some(aside), Some(folder)) = (&stopped, &folder) {
            set_aside::put_back(aside, folder).map_err(|why| {
                refused(format!(
                    "the folder of this worktree is still at {}, where an earlier removal left it, and cannot go back to {} \
                     ({why}). Move away what is there and try again",
                    aside.display(),
                    folder.display()
                ))
            })?;
        }
        // 3. what is lost, before anything changes
        let fate = folder.as_ref().map(|folder| fate(folder, admin, common)).transpose()?;
        let folder = folder.as_deref();
        let goes = folder.filter(|_| fate == Some(Fate::Goes));
        let more = |now: &Path| -> Result<()> {
            let lost = lost_in(self, common, admin, now)?;
            let more = set_aside::beyond(lost.0.iter(), confirmed.0.iter());
            if more.is_empty() { Ok(()) } else { Err(HalfMadeRefusal::MoreLost(more).into()) }
        };
        goes.map_or(Ok(()), more)?;
        let (aside_name, gone_name) =
            (set_aside::name(leftovers::WORKTREE_ASIDE), set_aside::name(leftovers::WORKTREE_GONE));
        let mut begun = Begun { admin, locked: false, noted: false, aside: None };
        let outcome = (|| -> Result<PathBuf> {
            step("half-made:lock")?;
            // (a Git that comes to its checkout now stops here; one that was killed in it left the file)
            begun.locked = lock_file::create_exclusive(&admin.join("index.lock")).is_ok();
            if let Some(folder) = goes {
                // 4. the note first: a stop after the rename must not leave a folder that nobody finds
                begun.noted = true;
                Note::write(admin, &aside_name, folder)
                    .map_err(|error| refused(format!("a note could not be written ({error})")))?;
                step("half-made:aside")?;
                let aside = set_aside::to(folder, common, &aside_name).map_err(|error| {
                    refused(format!(
                        "the folder {} could not be moved ({error}). Close the programs that have a file or folder in it open",
                        folder.display()
                    ))
                })?;
                begun.aside = Some((folder, aside));
                step("half-made:count")?;
                more(&begun.aside.as_ref().unwrap().1)?;
            } else {
                // (one of an earlier removal, whose folder is back)
                Note::remove(admin);
            }
            // 5. from here on the worktree is gone, which the new name says, and the note in it for the folder
            step("half-made:registration")?;
            if let Some(reason) = kept_modules::reason(admin) {
                return Err(refused(reason));
            }
            let away = common.join(&*gone_name);
            super::index_txn::rename_with_retry(admin, &away, Duration::from_secs(2))
                .map_err(|error| refused(format!("its registration could not be moved ({})", error.message())))?;
            Ok(away)
        })();
        let away = match outcome {
            Ok(away) => away,
            Err(error) => return Err(begun.undo_after(error)),
        };
        let worktrees = common.join("worktrees");
        if !set_aside::has_something(&worktrees) {
            let _ = std::fs::remove_dir(&worktrees);
        }
        let mut notes = Vec::new();
        if let Err(rest) = leftovers::finish(common, &away) {
            notes.push(format!(
                "The worktree is removed, but not everything of it could be deleted. {rest} The next removal tries again."
            ));
        }
        // (and what earlier removals left; not this one's again)
        notes.extend(leftovers::clean(common));
        drop((aside_name, gone_name));
        // 6. what stays
        match (folder, &fate) {
            (Some(folder), Some(Fate::Stays(why))) => {
                notes.push(format!("The folder {} was left as it is: {why}.", folder.display()));
            }
            (Some(folder), Some(Fate::Goes)) if set_aside::has_something(folder) => notes.push(format!(
                "A program has put something at {} again meanwhile. It was left there.",
                folder.display()
            )),
            (None, _) => notes.push(format!(
                "Where its folder is was not recorded yet. If there is an empty folder for it (\"{id}\"), delete it yourself."
            )),
            _ => {}
        }
        if let Some(branch) = branch {
            notes.push(format!("The branch '{branch}' was kept."));
        }
        Ok(notes)
    }
}
