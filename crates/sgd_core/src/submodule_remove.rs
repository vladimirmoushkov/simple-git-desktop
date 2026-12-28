//! `git submodule deinit --force -- <path>` and `git rm -- <path>` without a Git program, as one step that is done whole
//! or not at all. Git empties the folder first and may refuse afterwards (a changed `.gitmodules`, a locked index); here
//! nothing is deleted before the index without the submodule is in place:
//!
//! 1. Everything that can refuse is asked first, with `index.lock` and the locks of the configuration files held: what
//!    Git's two commands refuse, what is inside the folder and not in the list the person confirmed, a repository that
//!    would go with the folder, a link on the way.
//! 2. The folder is set aside with one rename, into this checkout's Git folder (`sgd-removed-<random>`), or beside itself
//!    when that is another volume.
//! 3. `core.worktree` leaves the configuration of the submodule's repository, the section leaves `.git/config`, then
//!    `.gitmodules`. Then the folder is counted again where it is now: a program that had a file of it open can have written
//!    it since the first count, and what the person did not confirm is not deleted. Last the index is committed without
//!    the submodule and with the new `.gitmodules`.
//! 4. The folder gets a name that says that it is of no use any more (`sgd-gone-submodule-<random>`, only in the Git
//!    folder) and is deleted. What cannot be deleted is a notice that names it: the removal is done. The next removal
//!    deletes what is left under such a name ([`leftovers`]).
//!
//! A step before 4 that fails puts everything back, byte for byte, and the folder under its name. A crash leaves the whole
//! folder where step 2 put it, and the next removal names it. What a program puts at the folder's old path meanwhile (an
//! editor that saves by a rename) is never deleted: the removal says that it is there; putting back does not replace it. The repository in `modules/<name>` stays, with its HEAD, its
//! branches, reflogs and stashes.
//!
//! Two refusals differ from Git, which goes on: a `.git` that is a folder (Git moves it into `.git/modules` first), and
//! another repository inside the folder (Git deletes it with its commits).
//!
//! In a sparse checkout a submodule outside is removed as one inside, folder and all, where `git rm` wants `--sparse`: the
//! person has named it, and what is in its folder was counted. With `.gitmodules` outside nothing is removed, since its section
//! could not be taken out.

use crate::Git;
use crate::errors::Decline;
use crate::kept_commits::{KeptCommits, count_kept_commits, repositories_in};
use crate::lfs::only_here::{self, Folder};
use crate::links::is_link;
use crate::model::{RepositoryLocation, RepositoryStatus};
use crate::native_write::config_text::{ConfigEdit, remove_sections, unset_all};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::leftovers;
use crate::native_write::path_removal::remove_untracked_in;
use crate::native_write::path_rules::is_dot_git_anywhere;
use crate::native_write::sparse::Rules;
use crate::native_write::{failpoint, fatal};
use crate::process::{git_error, unsupported_error};
use crate::set_aside::{self, LostFile, has_something, put_back};
use crate::submodule_config::{Modules, Recorded, check_submodule_name, name_is_a_safe_folder, recorded_gitmodules};
use crate::submodule_folder::{Stands, SubmoduleFolder};
use crate::submodules::submodule_git_directory;
use anyhow::Result;
use git2::Status;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What goes for good with a submodule's folder, and those of the submodules inside it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostWithSubmodule {
    /// The edited, staged, deleted and untracked files, also edited ones that Git was told not to look at
    /// (assume-unchanged, skip-worktree). Ignored files are not counted.
    pub changed: usize,
    /// The unchanged files of Git LFS whose content is nowhere else: the submodule's repository, which stays, does not
    /// have it. Paths from the submodule's folder.
    pub large: Vec<String>,
    /// All of them as they stood: what the person agrees to is this list, and not how long it is.
    files: Lost,
}

/// What stays when a submodule is removed, and holds commits that may be nowhere else.
#[derive(Debug, Default)]
pub struct StaysWithSubmodule {
    /// The submodule's repository first, then those of the submodules inside it. Empty when there is none.
    pub repositories: Vec<StayingRepository>,
    /// The checkout is a linked worktree, whose own Git folder has these repositories: they go when it is removed.
    pub until_the_worktree_is_removed: bool,
}

#[derive(Debug)]
pub struct StayingRepository {
    pub directory: PathBuf,
    /// Or why it could not be counted, which is not the same as nothing.
    pub kept: std::result::Result<KeptCommits, String>,
}

impl LostWithSubmodule {
    pub fn count(&self) -> usize {
        self.changed + self.large.len()
    }
}

/// Which files are lost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Lost {
    changed: Vec<LostFile>,
    large: Vec<LostFile>,
}

impl Lost {
    fn files(&self) -> impl Iterator<Item = &LostFile> {
        self.changed.iter().chain(&self.large)
    }

    /// [`set_aside::beyond`].
    fn beyond(&self, agreed: &Lost) -> Vec<String> {
        set_aside::beyond(self.files(), agreed.files())
    }
}

/// A look at what is lost with the folder `goes`.
struct Look<'a> {
    goes: &'a Path,
    /// The repositories of the folder and of those inside it, by their paths from it: found by the look at the folder's
    /// own place, needed by the one after it was set aside, where no `.git` file leads to its repository.
    repositories: HashMap<String, RepositoryLocation>,
    set_aside: bool,
}

const OP: &str = "remove a submodule";
const GITLINK: u32 = 0o160000;
/// How a folder that was set aside is called, with something random after it.
const ASIDE: &str = leftovers::SUBMODULE_ASIDE;

/// Every entry of `folder` (`set_aside::entries`).
fn entries(folder: &Path) -> Result<Vec<(PathBuf, std::fs::Metadata)>> {
    set_aside::entries(folder).map_err(|(path, error)| cannot_look(&path, &error))
}

/// Folders that an earlier removal, stopped half-way, set aside here.
fn left_aside(places: &[&Path]) -> Vec<String> {
    let note = |path: &PathBuf| {
        format!(
            "{} is the folder of a submodule whose earlier removal did not finish. Look into it, then delete it.",
            path.display()
        )
    };
    set_aside::left(places, ASIDE).iter().map(note).collect()
}

fn refused(text: impl std::fmt::Display) -> anyhow::Error {
    unsupported_error(OP, format!("{text}; nothing was changed"))
}

fn cannot_look(path: &Path, error: &std::io::Error) -> anyhow::Error {
    refused(format!("{} could not be looked at ({error})", path.display()))
}

type StatusOf = fn(&Git, &RepositoryLocation) -> Result<RepositoryStatus, Decline>;

type Edited = std::result::Result<Option<String>, String>;

/// A configuration file under its lock and what replaces it, then what is needed to put it back.
struct Edit {
    file: PathBuf,
    held: Option<ConfigEdit>,
    before: String,
    after: String,
}

impl Edit {
    /// None when `edit` has nothing to change.
    fn begin(file: &Path, edit: impl FnOnce(&str) -> Edited) -> Result<Option<Edit>> {
        let held = ConfigEdit::begin_file(file, OP)?;
        let before = held.text().to_string();
        let after = edit(&before).map_err(|why| refused(format!("{} cannot be edited ({why})", file.display())))?;
        Ok(after.map(|after| Edit { file: file.to_path_buf(), held: Some(held), before, after }))
    }

    fn write(&mut self) -> Result<()> {
        match self.held.take() {
            Some(held) => held.commit(&self.after),
            None => Ok(()),
        }
    }

    /// The file as it was; only over what this call wrote.
    fn put_back(&self) -> Result<()> {
        let held = ConfigEdit::begin_file(&self.file, OP)?;
        if held.text() != self.after {
            return Err(git_error("another program has changed it since", 1));
        }
        held.commit(&self.before)
    }
}

/// What has been done so far, to be taken back in the opposite order.
#[derive(Default)]
struct Done {
    /// The submodule's folder and where it is now.
    aside: Option<(SubmoduleFolder, PathBuf)>,
    written: Vec<Edit>,
}

impl Done {
    fn undo_after(self, error: anyhow::Error) -> anyhow::Error {
        if self.aside.is_none() && self.written.is_empty() {
            return error;
        }
        let mut left = Vec::new();
        for edit in self.written.iter().rev() {
            if let Err(why) = edit.put_back() {
                left.push(format!("{} could not be put back: {why:#}.", edit.file.display()));
            }
        }
        if let Some((folder, aside)) = &self.aside
            && let Err(why) = folder.check().and_then(|()| Ok(put_back(aside, folder)?))
        {
            left.push(format!(
                "The submodule's folder is whole, but it is still at {} ({why:#}). Move it back to {} yourself.",
                aside.display(),
                folder.display()
            ));
        }
        let end = if left.is_empty() { "Nothing was changed.".to_string() } else { left.join("\n") };
        git_error(format!("{error:#}\nThe submodule was not removed. {end}"), 1)
    }
}

/// Refuses when `.gitmodules` is there, or recorded, and outside the sparse checkout: the section could not be taken out of it.
fn refuse_modules_outside(repo: &git2::Repository, worktree: &Path) -> Result<()> {
    if Rules::read(repo, OP)?.contains(b".gitmodules") {
        return Ok(());
    }
    let is_nowhere = matches!(recorded_gitmodules(repo).map_err(|error| fatal(&error))?, Recorded::Nowhere)
        && !has_something(&worktree.join(".gitmodules"));
    if is_nowhere {
        return Ok(());
    }
    Err(refused(
        "the file .gitmodules is outside the sparse checkout, so the submodule's section could not be taken out of it. Add it \
         to the patterns of the sparse checkout first, then remove the submodule again",
    ))
}

/// Refuses a repository inside `folder` that is not a submodule of the submodule: it would go with its commits. The
/// repositories of its submodules are in `repository/modules`, and stay.
fn refuse_foreign_repositories(folder: &Path, repository: Option<&Path>, path: &str) -> Result<()> {
    let own = repository.and_then(|repository| std::fs::canonicalize(repository.join("modules")).ok());
    let mut folders = vec![folder.to_path_buf()];
    while let Some(at) = folders.pop() {
        let found = entries(&at)?;
        let foreign = || {
            let inside = at.strip_prefix(folder).unwrap_or(&at).to_string_lossy().replace('\\', "/");
            let shown = if inside.is_empty() { path.to_string() } else { format!("{path}/{inside}") };
            Err(refused(format!(
                "the folder {shown} in the submodule is a repository of its own, which would be deleted with its commits. \
                 Move it out of the submodule first"
            )))
        };
        let has = |name: &str, folder: bool| {
            found.iter().any(|(path, meta)| path.file_name().is_some_and(|n| n == name) && meta.is_dir() == folder)
        };
        if has("HEAD", false) && has("objects", true) && has("refs", true) {
            return foreign();
        }
        for (entry, meta) in &found {
            if is_link(meta) {
                continue;
            }
            if !entry.file_name().is_some_and(|name| is_dot_git_anywhere(&name.to_string_lossy())) {
                if meta.is_dir() {
                    folders.push(entry.clone());
                }
                continue;
            }
            // (the submodule's own `.git` was looked at by the caller)
            if at == folder && repository.is_some() {
                continue;
            }
            let leads_to = submodule_git_directory(&at).and_then(|directory| std::fs::canonicalize(directory).ok());
            let inside_own = matches!((&leads_to, &own), (Some(to), Some(own)) if to.starts_with(own) && to != own);
            if meta.is_dir() || !inside_own {
                return foreign();
            }
        }
    }
    Ok(())
}

impl Git {
    /// How many files [`Git::lost_with_submodule`] names.
    pub fn count_lost_with_submodule(&self, checkout: &RepositoryLocation, path: &str) -> Result<usize> {
        Ok(self.lost_with_submodule(checkout, path)?.count())
    }

    /// What removing the submodule at `path` would lose for good. An error when it cannot be told.
    pub fn lost_with_submodule(&self, checkout: &RepositoryLocation, path: &str) -> Result<LostWithSubmodule> {
        let relative = crate::submodules::submodule_path(path)?;
        let worktree = checkout.worktree_path.clone().unwrap_or_default();
        let folder = SubmoduleFolder::of(&worktree, &relative)?;
        let lost = self.lost_in("", &mut Look { goes: &folder, repositories: HashMap::new(), set_aside: false })?;
        let large = lost.large.iter().map(|file| file.name.clone()).collect();
        Ok(LostWithSubmodule { changed: lost.changed.len(), large, files: lost })
    }

    /// Where the repository of the submodule at `path` stays when it is removed, and what is in it that no remote branch has,
    /// each number up to `limit`. Also when the submodule is not checked out, or its folder is gone. By itself, since it can
    /// take long in a large repository; `cancel` ends it. An error when the removal would refuse the submodule's repository.
    pub fn stays_with_submodule(
        &self,
        checkout: &RepositoryLocation,
        path: &str,
        limit: usize,
        cancel: &crate::Cancel,
    ) -> Result<StaysWithSubmodule> {
        let relative = crate::submodules::submodule_path(path)?;
        let worktree = checkout.worktree_path.clone().unwrap_or_default();
        let git_directory = crate::native_write::resolved_folder(&checkout.git_directory);
        let folder = SubmoduleFolder::of(&worktree, &relative)?;
        let checked_out = match is_there(&folder, &relative)? {
            true => own_repository(&folder, &git_directory, &relative)?,
            false => None,
        };
        let first = match checked_out {
            Some(repository) => repository,
            None => {
                let repo = self.open_for_submodules(checkout)?;
                let modules = Self::modules_of(&repo, checkout)?;
                // (without a section the path is the name that Git gave it)
                let name = modules.by_path(relative.as_bytes()).map_or(relative.as_str(), |entry| entry.name.as_str());
                if !check_submodule_name(name) || !name_is_a_safe_folder(name) {
                    return Err(refused(format!("the name of the submodule '{path}' is no name for a folder")));
                }
                git_directory.join("modules").join(name)
            }
        };
        let mut repositories = Vec::new();
        for directory in repositories_in(&first)? {
            let kept = match count_kept_commits(&directory, limit, cancel) {
                Err(error) if crate::is_cancelled(&error) => return Err(error),
                counted => counted.map_err(|error| format!("{error:#}")),
            };
            repositories.push(StayingRepository { directory, kept });
        }
        let until_the_worktree_is_removed = checkout.git_directory != checkout.common_directory;
        Ok(StaysWithSubmodule { repositories, until_the_worktree_is_removed })
    }

    /// The part of the folder `inside`, which is "" or the path of a submodule somewhere in it.
    fn lost_in(&self, inside: &str, look: &mut Look<'_>) -> Result<Lost> {
        let below = |name: &str| if inside.is_empty() { name.to_string() } else { format!("{inside}/{name}") };
        let changed = |changed| Lost { changed, large: Vec::new() };
        // (a link above it goes, and what it leads to stays)
        if !inside.is_empty() && SubmoduleFolder::look(look.goes, inside)? == Stands::BehindALink {
            return Ok(Lost::default());
        }
        let folder = &if inside.is_empty() { look.goes.to_path_buf() } else { look.goes.join(inside) };
        match folder.symlink_metadata() {
            Err(error) if crate::not_there::is_missing(&error) => return Ok(Lost::default()),
            Err(error) => return Err(cannot_look(folder, &error)),
            Ok(meta) if !meta.is_dir() || is_link(&meta) => {
                return Ok(changed(vec![LostFile::at(folder, inside.to_string())]));
            }
            Ok(_) => {}
        }
        if folder.join(".git").symlink_metadata().is_err() {
            // not checked out: Git deletes what is in the folder all the same
            let files = set_aside::files_in(folder).map_err(|(path, error)| cannot_look(&path, &error))?;
            let lost = files.iter().map(|file| LostFile::at(&folder.join(file), below(&set_aside::shown(file))));
            return Ok(changed(lost.collect()));
        }
        let unread =
            |why: String| refused(format!("what changed inside {} cannot be counted ({why})", folder.display()));
        let found = match look.repositories.get(inside) {
            Some(known) if look.set_aside => {
                Ok(RepositoryLocation { worktree_path: Some(folder.clone()), ..known.clone() })
            }
            _ => self.open(folder),
        };
        let location = found.map_err(|error| unread(format!("{error:#}")))?;
        let (place, status) = match look.set_aside {
            true => {
                (Folder::set_aside(folder, &location.git_directory), crate::native::whole_status_set_aside as StatusOf)
            }
            false => (Folder::at(folder), crate::native::whole_status as StatusOf),
        };
        let (status, pointers) = only_here::beside(place, || status(self, &location));
        let status = status.map_err(|decline| unread(decline.reason().to_string()))?;
        // (a submodule in it that only changed inside is counted by its own files below)
        let own = status.changes.iter().filter(|change| !change.is_submodule || change.commit_moved);
        let listed = status.changes.iter().map(|change| change.path.as_str()).collect();
        let large = pointers
            .and_then(|pointers| only_here::only_here(&location, place, look.goes, pointers, &listed, true))
            .map_err(unread)?;
        // (a file that cannot be read may be named already; each counts once)
        let unclear = status.unread.iter().map(|unread| &unread.path).filter(|path| !large.contains(path));
        let shown = |path: &String| match LostFile::at(&folder.join(path), below(path)) {
            LostFile { name, stands: None } => LostFile { name: format!("{name} (deleted)"), stands: None },
            there => there,
        };
        let mut lost = changed(own.map(|change| &change.path).chain(unclear).map(shown).collect());
        lost.large = large.iter().map(|path| LostFile::at(&folder.join(path), below(path))).collect();
        // (also one that Git was told not to look at; what is not there counts nothing)
        let index = location.git_directory.join("index");
        let index = self.format_at(&location.git_directory).and_then(|ids| crate::index::read_index(&index, ids));
        let index = index.ok_or_else(|| unread("its index cannot be read".to_string()))?;
        for path in
            index.entries.iter().filter(|entry| entry.mode == GITLINK && entry.stage == 0).map(|entry| &entry.path)
        {
            let more = self.lost_in(&below(path), look)?;
            lost.changed.extend(more.changed);
            lost.large.extend(more.large);
        }
        look.repositories.insert(inside.to_string(), location);
        Ok(lost)
    }

    /// The native `remove_submodule`; the caller holds the write lock. `confirmed`: what the person was told is lost
    /// (`lost_with_submodule`). The answer is what they should know afterwards.
    pub(crate) fn native_remove_submodule(
        &self,
        checkout: &RepositoryLocation,
        path: &str,
        confirmed: &LostWithSubmodule,
    ) -> Result<Vec<String>> {
        let worktree = checkout
            .worktree_path
            .clone()
            .ok_or_else(|| git_error("fatal: this operation must be run in a work tree", 128))?;
        let worktree = crate::native_write::resolved_folder(&worktree);
        let git_directory = crate::native_write::resolved_folder(&checkout.git_directory);
        // 1. what refuses, with every lock held
        let repo = Rc::new(self.open_for_submodules(checkout)?);
        crate::native_write::interrupted_merge::before_write(&repo, OP)?;
        crate::native_write::stopped_switch::before_write(self, &repo, &crate::Cancel::new())?;
        let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
        refuse_modules_outside(&txn.repo, &worktree)?;
        let entry = txn.index.get_path(Path::new(path), 0).filter(|entry| {
            // (with `core.ignorecase` the look finds other capitals too)
            entry.mode == GITLINK && entry.path == path.as_bytes()
        });
        let Some(entry) = entry else {
            let odd = txn
                .index
                .iter()
                .any(|entry| std::str::from_utf8(&entry.path).is_err() && String::from_utf8_lossy(&entry.path) == path);
            return Err(match odd {
                true => refused(format!("the path of the submodule '{path}' is not UTF-8 text")),
                false => git_error(format!("error: '{path}' is not a submodule in the index; nothing was changed"), 1),
            });
        };
        let committed = txn.repo.head().ok().and_then(|head| head.peel_to_tree().ok());
        let committed = committed.and_then(|tree| tree.get_path(Path::new(path)).ok());
        if !committed.is_some_and(|old| old.id() == entry.id && old.filemode() as u32 == GITLINK) {
            return Err(git_error(
                format!(
                    "error: the submodule '{path}' has a staged change that is not committed (it was just added, or \
                     another commit of it is staged). Commit or unstage it, then remove the submodule; nothing was \
                     changed."
                ),
                1,
            ));
        }
        let folder = folder_to_remove(&worktree, path)?;
        let there = is_there(&folder, path)?;
        let modules_file = worktree.join(".gitmodules");
        let declared = match modules_file.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(cannot_look(&modules_file, &error)),
            Ok(meta) if !meta.is_file() || is_link(&meta) => {
                return Err(refused(".gitmodules is not a plain file"));
            }
            Ok(_) => {
                let state = txn.repo.status_file(Path::new(".gitmodules")).map_err(|error| fatal(&error))?;
                if state.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE | Status::CONFLICTED) {
                    let text = "fatal: please stage your changes to .gitmodules or stash them to proceed";
                    return Err(git_error(format!("{text}; nothing was changed"), 128));
                }
                Modules::read(&modules_file)?.by_path(path.as_bytes()).cloned()
            }
        };
        if declared.as_ref().is_some_and(|entry| entry.not_text == Some("name")) {
            return Err(refused(format!("the name of the submodule '{path}' is not UTF-8 text")));
        }
        let repository = if there { own_repository(&folder, &git_directory, path)? } else { None };
        let mut notes = left_aside(&[&git_directory, folder.parent().unwrap_or(&worktree)]);
        let mut look = Look { goes: &folder, repositories: HashMap::new(), set_aside: false };
        let mut known = Lost::default();
        if there {
            refuse_foreign_repositories(&folder, repository.as_deref(), path)?;
            known = self.lost_in("", &mut look)?;
            let more = known.beyond(&confirmed.files);
            if !more.is_empty() {
                let more: Vec<&str> = more.iter().map(String::as_str).collect();
                return Err(git_error(
                    format!(
                        "error: the submodule '{path}' has changed since you confirmed, and this would be lost without your \
                         consent: {}. Nothing was changed; look at it and remove the submodule again.",
                        set_aside::named(&more)
                    ),
                    1,
                ));
            }
        }
        let mut edits = Vec::new();
        // (Git's `deinit` goes by the section: without one it leaves the settings alone, and `git rm` does not touch them)
        if let (Some(repository), Some(_)) = (&repository, &declared) {
            edits.extend(Edit::begin(&repository.join("config"), |text| unset_all(text, "core.worktree"))?);
        }
        if let Some(entry) = &declared {
            let without = |text: &str| -> Edited { Ok(remove_sections(text, "submodule", &entry.name)) };
            edits.extend(Edit::begin(&checkout.common_directory.join("config"), without)?);
            edits.extend(Edit::begin(&modules_file, without)?);
        } else {
            notes.push(format!("{path} has no section in .gitmodules, so no settings were removed with it."));
        }
        // 2. and 3.
        let (aside_name, gone_name) = (set_aside::name(ASIDE), set_aside::name(leftovers::SUBMODULE_GONE));
        let mut done = Done::default();
        let outcome = (|| -> Result<()> {
            if there {
                failpoint("submodule-remove:aside").map_err(|error| not_aside(path, &error))?;
                folder.check()?;
                done.aside = Some((
                    folder.clone(),
                    set_aside::to(&folder, &git_directory, &aside_name).map_err(|error| not_aside(path, &error))?,
                ));
            }
            for (step, mut edit) in edits.drain(..).enumerate() {
                failpoint(&format!("submodule-remove:edit-{step}"))
                    .map_err(|error| git_error(format!("fatal: cannot write {}: {error}", edit.file.display()), 128))?;
                edit.write()?;
                done.written.push(edit);
            }
            txn.stage_delete(path).map_err(|error| fatal(&error))?;
            if declared.is_some() {
                txn.stage(".gitmodules").map_err(|error| fatal(&error))?;
            }
            crate::native_write::staging::smudge_racy_entries(&mut txn, self, OP).map_err(|error| fatal(&error))?;
            failpoint("submodule-remove:index")
                .map_err(|error| git_error(format!("fatal: unable to write the index: {error}"), 128))?;
            if let Some((_, aside)) = &done.aside {
                let mut look = Look { goes: aside, set_aside: true, ..look };
                refuse_more(path, &self.lost_in("", &mut look)?.beyond(&known))?;
            }
            txn.commit().map_err(|error| fatal(&error))
        })();
        if let Err(error) = outcome {
            return Err(done.undo_after(error));
        }
        // 4. the removal is done; only now something is deleted
        if let Some((_, aside)) = done.aside
            && let aside = leftovers::is_final(aside, &git_directory, &gone_name)
            && let (Some(place), Some(name)) = (aside.parent(), aside.file_name())
        {
            let removal = remove_untracked_in(place, &[PathBuf::from(name)], None);
            if !removal.notices.is_empty() {
                // (only the new name lets the next removal delete it)
                let has_new_name = name.to_str().is_some_and(|name| name.starts_with(leftovers::SUBMODULE_GONE));
                let beside = match place == git_directory {
                    true if has_new_name => " The next removal tries again.",
                    true => " Look into it, then delete it yourself: the next removal only names it.",
                    false => " It shows as untracked until you delete it; do not commit it.",
                };
                notes.push(format!(
                    "The submodule is removed, but its folder could not be deleted completely. The rest is in {}: {}.{beside}",
                    aside.display(),
                    removal.notices.join("; ")
                ));
            }
        }
        // (and what earlier removals left; not this one's again)
        notes.extend(leftovers::clean(&git_directory));
        drop((aside_name, gone_name));
        if there && has_something(&folder) {
            notes.push(format!(
                "The submodule is removed, but a program has put something at {path} again meanwhile. It was left there; \
                 look whether you still need it."
            ));
        }
        Ok(notes)
    }
}

/// Refuses to delete `more`, the files that are lost now and were not when the person's number was compared.
fn refuse_more(path: &str, more: &[String]) -> Result<()> {
    if more.is_empty() {
        return Ok(());
    }
    let more: Vec<&str> = more.iter().map(|name| if name.is_empty() { path } else { name }).collect();
    Err(git_error(
        format!(
            "error: the submodule '{path}' changed while it was being removed, and this would be lost without your \
             consent: {}. Look at it and remove the submodule again.",
            set_aside::named(&more)
        ),
        1,
    ))
}

/// A link on the way or in its place is refused, as by Git.
fn folder_to_remove(worktree: &Path, path: &str) -> Result<SubmoduleFolder> {
    SubmoduleFolder::of(worktree, path).map_err(|error| git_error(format!("{error:#}; nothing was changed"), 128))
}

/// Whether the submodule's folder is there. A file on the way or in its place is refused, as by Git.
fn is_there(folder: &SubmoduleFolder, path: &str) -> Result<bool> {
    match folder.stands()? {
        Stands::Folder => Ok(true),
        Stands::Nothing => Ok(false),
        Stands::File => {
            Err(git_error(format!("error: a file is in the place of the submodule '{path}'; nothing was changed"), 1))
        }
        Stands::Link | Stands::BehindALink => Err(folder.linked()),
    }
}

/// The repository that the `.git` file of the submodule leads to, which must be one that stays: below `modules` of this
/// checkout. None for a submodule that is not checked out.
fn own_repository(folder: &Path, git_directory: &Path, path: &str) -> Result<Option<PathBuf>> {
    let dot_git = folder.join(".git");
    match dot_git.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(cannot_look(&dot_git, &error)),
        Ok(meta) if meta.is_file() && !is_link(&meta) => {}
        Ok(_) => {
            return Err(refused(format!(
                "the submodule '{path}' has its repository in its own folder ({path}/.git), so its commits would be \
                 deleted with it. Move the folder {path} to a place outside this repository, which keeps its commits and \
                 stashes, and then remove the submodule here. With Git installed, `git submodule absorbgitdirs -- {path}` \
                 moves the repository to .git/modules instead"
            )));
        }
    }
    let leads_to = submodule_git_directory(folder).and_then(|directory| std::fs::canonicalize(directory).ok());
    let modules = std::fs::canonicalize(git_directory.join("modules")).ok();
    match (leads_to, modules) {
        (Some(to), Some(modules)) if to.starts_with(&modules) && to != modules => {
            // (as a person writes it: Windows' own answer begins with `\\?\`)
            Ok(Some(crate::native_write::resolved_folder(&to)))
        }
        _ => Err(refused(format!(
            "the .git file of the submodule '{path}' does not lead to a repository in this checkout's Git folder"
        ))),
    }
}

fn not_aside(path: &str, error: &std::io::Error) -> anyhow::Error {
    refused(format!(
        "the folder {path} could not be moved ({error}). Close the programs that have a file or folder in it open"
    ))
}
