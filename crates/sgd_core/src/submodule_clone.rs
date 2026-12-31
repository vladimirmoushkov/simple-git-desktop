//! The files of a submodule that is not there yet: its repository below `.git/modules/<name>`, the `.git` file that
//! points to it, `core.worktree`, the checkout of the recorded commit into an empty folder, and the exact undo of what
//! one call created. Nothing here overwrites or removes a file that was there before the call: a folder that is not
//! empty is refused, a link in the path is refused, and the undo removes only what the call itself made (a file that
//! appeared meanwhile keeps its folder alive, and is named).

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{GitError, git_error, unsupported_error};
use crate::links::is_link_at;
use crate::model::RepositoryLocation;
use crate::native_write::config_text::Written;
use crate::native_write::path_rules::{System, cannot_be_held, is_dot_git_anywhere};
use crate::native_write::sharing;
use crate::native_write::worktree_writer::MadeFile;
use crate::network_native::CloneOptions;
use crate::paths::full_path;
use crate::progress::Progress;
use crate::submodule_folder::SubmoduleFolder;
use crate::transport::GitAuthentication;
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What one call created, to be taken back in reverse order if a later step fails.
#[derive(Default)]
pub(crate) struct Created {
    files: Vec<PathBuf>,
    /// The files of the first checkout. One that somebody has written to since is theirs.
    checked_out: Vec<MadeFile>,
    dirs: Vec<PathBuf>,
    /// Folders this call moved into place whole: everything in them is ours, also what was written there afterwards (the
    /// repository's index, its logs).
    trees: Vec<PathBuf>,
    /// What the file writer could not do in the new submodule's first checkout (a file left unwritten), named.
    pub(crate) notices: Vec<String>,
    /// The names of the server that no reference can have, which the clone left out: it is whole without them.
    pub(crate) left_out: Vec<String>,
}

/// `remove_file` removes a read-only file by itself (Windows 10 and later). The attribute is never cleared first: the file
/// may have another name, which that would change too.
fn remove_file_anyway(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

impl Created {
    pub(crate) fn file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    #[cfg(all(test, windows))]
    pub(crate) fn dir(&mut self, path: PathBuf) {
        self.dirs.push(path);
    }

    /// Creates `path` and every missing folder above it, one `create_dir` at a time, and keeps the list of those it
    /// really made (a folder that another writer made first is not ours).
    pub(crate) fn create_dirs(&mut self, path: &Path) -> std::io::Result<()> {
        let mut missing = Vec::new();
        let mut at = Some(path);
        while let Some(current) = at {
            if current.symlink_metadata().is_ok() {
                break;
            }
            missing.push(current.to_path_buf());
            at = current.parent();
        }
        for folder in missing.into_iter().rev() {
            match std::fs::create_dir(&folder) {
                Ok(()) => {
                    self.dirs.push(folder.clone());
                    sharing::folder(&folder)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Everything below `root` as it is now (the files and folders of a repository that was just moved into place).
    pub(crate) fn adopt_tree(&mut self, root: &Path) {
        fn walk(path: &Path, created: &mut Created) {
            let Ok(entries) = std::fs::read_dir(path) else { return };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() && !kind.is_symlink() {
                    created.dirs.push(entry.path());
                    walk(&entry.path(), created);
                } else {
                    created.files.push(entry.path());
                }
            }
        }
        self.dirs.push(root.to_path_buf());
        self.trees.push(root.to_path_buf());
        walk(root, self);
    }

    /// Removes, newest first, the files this call wrote and then the folders it made that are empty. Returns what is
    /// still there (a file that is not ours, or a folder that something else was put into).
    pub(crate) fn undo(self) -> Left {
        let mut left = BTreeSet::new();
        // A path this call recorded can have a link above it by now (a file system that folds capitals lets a link replace
        // a folder): nothing is removed through one, it is named instead.
        let made: BTreeSet<PathBuf> = self.dirs.iter().cloned().collect();
        let through_a_link = |path: &Path| {
            let mut at = path.parent();
            while let Some(parent) = at {
                if is_link_at(parent) {
                    return true;
                }
                if !made.contains(parent) {
                    // the first folder this call did not make: what is above it is not this call's to judge
                    return false;
                }
                at = parent.parent();
            }
            false
        };
        // The files of the checkout first: one that was changed since they were written is somebody's work. What it was
        // changed from is in the submodule's repository, so that stays too, and the `.git` file that leads there.
        let mut changed = BTreeSet::new();
        for file in self.checked_out.iter().rev() {
            let path = &file.path;
            let there = path.symlink_metadata().is_ok();
            if through_a_link(path) {
                left.insert(path.display().to_string());
            } else if there && !file.is_untouched() {
                changed.insert(path.display().to_string());
            } else if there
                && let Err(error) = remove_file_anyway(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                left.insert(path.display().to_string());
            }
        }
        if !changed.is_empty() {
            let of_the_repository = |dir: &PathBuf| self.trees.iter().any(|tree| dir.starts_with(tree));
            let mut dirs: Vec<&PathBuf> = self.dirs.iter().filter(|dir| !of_the_repository(dir)).collect();
            dirs.sort();
            for dir in dirs.into_iter().rev().filter(|dir| !through_a_link(dir)) {
                // (one that holds something stays)
                let _ = std::fs::remove_dir(dir);
            }
            left.extend(self.trees.iter().map(|tree| tree.display().to_string()));
            return Left { changed: changed.into_iter().collect(), others: left.into_iter().collect() };
        }
        for file in self.files.iter().rev() {
            if through_a_link(file) {
                left.insert(file.display().to_string());
                continue;
            }
            if let Err(error) = remove_file_anyway(file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                left.insert(file.display().to_string());
            }
        }
        // what was written into a repository folder after it was moved in: the whole tree goes, the link-free way (a link
        // inside is removed itself, never followed)
        for tree in self.trees.iter().rev() {
            if !through_a_link(tree) && !is_link_at(tree) {
                // (another program can hold a file of it for a moment)
                crate::network::remove_clone(tree);
            }
        }
        left.retain(|path| Path::new(path).symlink_metadata().is_ok());
        let mut dirs = self.dirs;
        dirs.sort();
        dirs.dedup();
        for dir in dirs.iter().rev() {
            if through_a_link(dir) {
                left.insert(dir.display().to_string());
                continue;
            }
            if let Err(error) = std::fs::remove_dir(dir)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                left.insert(dir.display().to_string());
            }
        }
        Left { changed: Vec::new(), others: left.into_iter().collect() }
    }

    /// `undo`, with the leftovers added to `error` (they are the person's to look at).
    pub(crate) fn undo_after(self, error: anyhow::Error) -> anyhow::Error {
        let Left { changed, others } = self.undo();
        let mut text = Vec::new();
        if !changed.is_empty() {
            text.push(format!(
                "But these files of the new submodule were changed after they were written, so they were left in place, and \
                 the submodule's repository with them. Copy what you need to another place before you retry.\n\n{}",
                changed.join("\n")
            ));
        }
        if !others.is_empty() {
            let others = deepest(&others).join("\n");
            text.push(format!("These paths were left in place. Review them before retrying.\n\n{others}"));
        }
        if text.is_empty() {
            return error;
        }
        let said = cancel_that_left(&error).map_or_else(|| error.to_string(), str::to_string);
        git_error(format!("{said}\n\n{}", text.join("\n\n")), -1)
    }
}

/// The first line for an `error` after which something is left, when it is a Cancel: the status row shows that line
/// alone, so it must not read like a Cancel that left nothing. None for every other error, which keeps its own words.
pub(crate) fn cancel_that_left(error: &anyhow::Error) -> Option<&'static str> {
    crate::cancel::is_cancelled(error).then_some("Cancelled, but not everything could be taken back. See Details.")
}

/// `paths` without those that another of them lies below: a folder that is only the way to one is not named beside it.
fn deepest(paths: &[String]) -> Vec<&str> {
    let is_the_way = |path: &str| paths.iter().any(|other| other != path && Path::new(other).starts_with(path));
    paths.iter().map(String::as_str).filter(|path| !is_the_way(path)).collect()
}

/// What an undo left in place.
pub(crate) struct Left {
    /// Files of the checkout that somebody has changed since.
    pub(crate) changed: Vec<String>,
    /// What could not be removed, or is not this call's.
    pub(crate) others: Vec<String>,
}

/// `target` as seen from the folder `base`, with `/`. Another drive keeps the absolute path.
pub(crate) fn relative_path(target: &Path, base: &Path) -> String {
    let normal = |path: &Path| -> Vec<String> {
        full_path(path)
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("//?/")
            .split('/')
            .filter(|part| !part.is_empty())
            .map(String::from)
            .collect()
    };
    let (target_parts, base_parts) = (normal(target), normal(base));
    let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    let common = target_parts.iter().zip(&base_parts).take_while(|(a, b)| same(a, b)).count();
    if common == 0 {
        return target_parts.join("/");
    }
    let mut parts = vec!["..".to_string(); base_parts.len() - common];
    parts.extend(target_parts[common..].iter().cloned());
    parts.join("/")
}

/// What the `.git` file in `folder` says.
pub(crate) fn pointer_to(gitdir: &Path, folder: &Path) -> String {
    format!("gitdir: {}\n", relative_path(gitdir, folder))
}

/// What Git checks before it makes or uses the repository of a submodule: the repository of a submodule must not be
/// inside the repository of another one (CVE-2024-32002, the name `a/modules/b` while `a` exists), and nothing on the
/// way may be a link. `git_directory`: that of the worktree. A linked one has repositories of its own for its
/// submodules (in `worktrees/<id>/modules`), as with Git: one that two folders share knows only the files of the one
/// that came last.
pub(crate) fn checked_git_dir(git_directory: &Path, name: &str) -> Result<PathBuf> {
    if !crate::submodule_config::name_is_a_safe_folder(name)
        || name.split(['/', '\\']).any(is_dot_git_anywhere)
        || cannot_be_held(&name.replace('\\', "/"), System::here())
    {
        return Err(git_error(format!("fatal: refusing to use the submodule name '{name}'"), 128));
    }
    let modules = git_directory.join("modules");
    // `modules` itself replaced by a link would take the staging folder, the rename and the removal elsewhere
    if is_link_at(&modules) {
        return Err(git_error(
            format!("fatal: refusing to create/use '{}' because it is a link", modules.display()),
            128,
        ));
    }
    let mut current = modules.clone();
    let parts: Vec<&str> = name.split(['/', '\\']).collect();
    for (at, part) in parts.iter().enumerate() {
        current.push(part);
        if current.symlink_metadata().is_ok() && is_link_at(&current) {
            return Err(git_error(
                format!("fatal: refusing to create/use '{}' in another submodule's git dir", current.display()),
                128,
            ));
        }
        let last = at + 1 == parts.len();
        if !last && (current.join("HEAD").is_file() || current.join("config").is_file()) {
            return Err(git_error(
                format!(
                    "fatal: refusing to create/use '{}' in another submodule's git dir",
                    modules.join(parts.join("/")).display().to_string().replace('\\', "/")
                ),
                128,
            ));
        }
    }
    Ok(modules.join(parts.join("/")))
}

/// Another folder than `folder` whose `.git` file leads to the repository `gitdir` and which that repository names as its
/// working folder.
pub(crate) fn used_by_another(gitdir: &Path, folder: &Path) -> Option<PathBuf> {
    let config = git2::Config::open(&gitdir.join("config")).ok()?;
    let named = crate::config_value::bytes(&config, "core.worktree").ok()??;
    let other = std::fs::canonicalize(gitdir.join(crate::paths::from_bytes(&named)?)).ok()?;
    let leads_to = std::fs::canonicalize(crate::submodules::submodule_git_directory(&other)?).ok()?;
    let differs = std::fs::canonicalize(folder).ok().is_none_or(|folder| folder != other);
    (differs && Some(leads_to) == std::fs::canonicalize(gitdir).ok()).then_some(other)
}

/// Refuses to put `folder` in the place of the folder that uses the repository `gitdir`: that one would then show the changes of
/// the wrong folder.
pub(crate) fn refuse_used_by_another(gitdir: &Path, folder: &Path) -> Result<()> {
    let Some(other) = used_by_another(gitdir, folder) else { return Ok(()) };
    Err(git_error(
        format!(
            "fatal: the repository for the submodule '{}' ({}) is in use by the folder '{}'.\n\n\
             The setting core.worktree of that repository names it.",
            folder.display(),
            gitdir.display(),
            other.display()
        ),
        128,
    ))
}

/// What the call needs to put a submodule in place.
pub(crate) struct Place<'a> {
    pub name: &'a str,
    pub path: &'a str,
    /// Of `path`.
    pub folder: SubmoduleFolder,
    /// The address to clone from, resolved.
    pub url: &'a str,
    /// The commit to detach at; `None` leaves HEAD on the branch the clone made (a new submodule).
    pub recorded: Option<Oid>,
    /// With `recorded` unset: the branch of `origin` to check out instead of the one the clone chose (`add -b`).
    pub branch: Option<&'a str>,
    /// The settings of the superproject.
    pub config: &'a git2::Config,
}

impl Git {
    /// Puts the submodule `place` in the superproject at `location`: clones into `.git/modules/<name>` (or reuses the
    /// folder that is there, which `submodule deinit` leaves behind), connects the folder, and checks out the recorded
    /// commit. A folder that is not empty is refused. Everything the call makes goes into `created`; on an error it
    /// is the caller's to take back (`Created::undo_after`).
    pub(crate) fn place_submodule(
        &self,
        location: &RepositoryLocation,
        place: &Place<'_>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
        created: &mut Created,
    ) -> Result<()> {
        let worktree = location
            .worktree_path
            .as_ref()
            .ok_or_else(|| git_error("fatal: this operation must be run in a work tree", 128))?;
        let gitdir = checked_git_dir(&location.git_directory, place.name)?;
        let folder = &place.folder;
        folder.check()?;
        if folder.refuse_unless_new().is_err() {
            crate::submodule_unfinished::clear_pointer(folder, &pointer_to(&gitdir, folder), false);
            folder.refuse_unless_new()?;
        }
        let reuse = match gitdir.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() && gitdir.join("HEAD").is_file() => true,
            Ok(_) => {
                return Err(git_error(format!("fatal: '{}' exists but is not a Git folder", gitdir.display()), 128));
            }
            Err(_) => false,
        };
        let io = |what: &str, error: std::io::Error| git_error(format!("fatal: {what}: {error}"), 128);
        let mut stage_dir: Option<PathBuf> = None;
        let mut initializing = false;
        let _patience = crate::held_file::patience();
        let before = |step: &str| drop(crate::native_write::failpoint(step));
        let outcome = (|| -> Result<()> {
            if reuse {
                refuse_used_by_another(&gitdir, folder)?;
                // (its `core.worktree` can name this folder, and it only opens when that is there)
                folder.check()?;
                created.create_dirs(folder).map_err(|error| io("could not create the submodule folder", error))?;
                self.refuse_staged_changes(&gitdir, place.recorded)?;
            } else {
                let parent = gitdir.parent().expect("a folder below modules").to_path_buf();
                {
                    // (the superproject's folders are shared as it says, the repository in them as its own settings say)
                    let _only = sharing::enter();
                    sharing::take(place.config, "update submodules", &[&location.common_directory])?;
                    created
                        .create_dirs(&parent)
                        .map_err(|error| io("could not create the folder for the repository", error))?;
                }
                // a short name: the clone lives at `<stage>/.git/` and a submodule of a submodule of a submodule sits deep
                // in a long path, where every character counts
                crate::submodule_unfinished::sweep_stages(&parent);
                let stage = {
                    let mut tries = 0;
                    loop {
                        let stage = parent.join(stage_name());
                        match std::fs::create_dir(&stage) {
                            Ok(()) => break stage,
                            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && tries < 20 => tries += 1,
                            Err(error) => return Err(io("could not prepare a clone", error)),
                        }
                    }
                };
                stage_dir = Some(stage.clone());
                let marked = |folder| {
                    crate::submodule_unfinished::mark(folder).map_err(|error| io("could not prepare a clone", error))
                };
                marked(&stage)?;
                // (opened as a new repository of ours until it is in place, and from then on like any other)
                let (_at_work, left_out) = self.clone_to_stage(
                    place.url,
                    worktree,
                    &stage,
                    &CloneOptions {
                        progress,
                        cancel,
                        profile,
                        from_user: Some(false),
                        follow_format: false,
                        above: Some(place.config),
                    },
                )?;
                created.left_out.extend(left_out.into_iter().map(|line| format!("{}: {line}", place.path)));
                // a clone takes the format of its source: one the engine does not write is not put into this repository
                let repo = crate::other_repository::open(&stage).map_err(|error| {
                    error.into_error("clone a submodule", &format!("the repository for '{}'", place.path))
                })?;
                if let Some(recorded) = place.recorded
                    && repo.find_commit(recorded).is_err()
                {
                    return Err(missing_commit(place.path, recorded));
                }
                drop(repo);
                cancel.check()?;
                if let Some(report) = progress {
                    report(Progress::phase(Progress::FINISHING, false));
                }
                if gitdir.symlink_metadata().is_ok() {
                    return Err(git_error(format!("fatal: '{}' was created meanwhile", gitdir.display()), 128));
                }
                if place.recorded.is_none() {
                    // (a new submodule: until it is staged only the mark says whose this repository is)
                    marked(&stage.join(".git"))?;
                } else {
                    crate::submodule_unfinished::mark_initializing(&stage.join(".git"))
                        .map_err(|error| io("could not prepare a clone", error))?;
                }
                before("submodule:move");
                let made = stage.join(".git");
                crate::held_file::move_folder(&made, &gitdir)
                    .map_err(|error| io("could not move the repository into place", error))
                    .map_err(|error| crate::held_file::told_new(&made, error))?;
                initializing = place.recorded.is_some();
                created.adopt_tree(&gitdir);
                crate::submodule_unfinished::unmark(&stage);
                let _ = std::fs::remove_dir(&stage);
                stage_dir = None;
            }
            if reuse && place.recorded.is_some() {
                crate::submodule_unfinished::mark_initializing(&gitdir)
                    .map_err(|error| io("could not write in the submodule's repository", error))?;
                initializing = true;
            }
            // (a clone can have taken long)
            folder.check()?;
            created.create_dirs(folder).map_err(|error| io("could not create the submodule folder", error))?;
            let worktree_setting = relative_path(folder, &gitdir);
            let pointer = folder.join(".git");
            let text = pointer_to(&gitdir, folder);
            // (whole or not there: Git takes an empty one for damage, in the repository around it too)
            if pointer.symlink_metadata().is_ok() {
                return Err(git_error(format!("fatal: '{}' was created meanwhile", pointer.display()), 128));
            }
            crate::native_write::lock_file::write_whole(&pointer, text.as_bytes(), None)
                .map_err(|error| io("could not write the .git file", error))?;
            created.file(pointer);
            // (a folder that was there before can have a configuration only its owner reads; it keeps its mode)
            Written::write(&gitdir.join("config"), "update submodules", |_| {
                Ok(vec![("core.worktree", worktree_setting.as_str())])
            })?;
            cancel.check()?;
            let repo = crate::other_repository::open(folder).map_err(|error| {
                error.into_error("update submodules", &format!("the repository of '{}'", folder.display()))
            })?;
            if let Some(recorded) = place.recorded {
                if repo.find_commit(recorded).is_err() {
                    self.fetch_into_submodule(folder, progress, cancel)?;
                    if repo.find_commit(recorded).is_err() {
                        return Err(missing_commit(place.path, recorded));
                    }
                }
                if reuse {
                    return self
                        .check_out_files(folder, created, |git, location, written| {
                            crate::lfs::bring::rounds(git, location, progress, cancel, |round| {
                                crate::submodule_checkout::check_out_detached(
                                    git,
                                    location,
                                    recorded,
                                    Some(&mut *written),
                                    cancel,
                                    round,
                                )
                            })
                        })
                        .map_err(|error| crate::submodule_native::unable_to_check_out(error, recorded, place.path));
                }
                before("submodule:detached");
                repo.set_head_detached(recorded)
                    .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
            } else if let Some(branch) = place.branch {
                // `git checkout -B <branch> origin/<branch>`: the branch starts where the remote's does and follows it
                let fatal =
                    |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
                let Ok(tip) = repo.refname_to_id(&format!("refs/remotes/origin/{branch}")) else {
                    return Err(git_error(
                        format!(
                            "fatal: 'origin/{branch}' is not a commit and a branch '{branch}' cannot be created from it"
                        ),
                        128,
                    ));
                };
                let commit = repo.find_commit(tip).map_err(fatal)?;
                before("submodule:branch");
                repo.branch(branch, &commit, true).map_err(fatal)?;
                let mut config = repo.config().map_err(fatal)?;
                before("submodule:settings");
                config.set_str(&format!("branch.{branch}.remote"), "origin").map_err(fatal)?;
                config.set_str(&format!("branch.{branch}.merge"), &format!("refs/heads/{branch}")).map_err(fatal)?;
                before("submodule:head");
                repo.set_head(&format!("refs/heads/{branch}")).map_err(fatal)?;
            }
            self.check_out_new_files(folder, &repo, progress, cancel, created)
        })()
        .map_err(|error| crate::held_file::told_new(&gitdir, error));
        if let Some(stage) = stage_dir {
            crate::network::remove_clone(&stage.join(".git"));
            crate::submodule_unfinished::unmark(&stage);
            let _ = std::fs::remove_dir(&stage);
        }
        // (an error is the caller's to take back, or says what is left)
        if initializing {
            crate::submodule_unfinished::unmark_initializing(&gitdir);
        }
        outcome
    }

    /// The files of HEAD into the folder, which is empty: new files only, written by the same guard and writer as a switch
    /// (Git's initial checkout), with the conversions the attributes ask for.
    pub(crate) fn check_out_new_files(
        &self,
        folder: &SubmoduleFolder,
        repo: &Repository,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        created: &mut Created,
    ) -> Result<()> {
        let Some(commit) = repo.head().ok().and_then(|head| head.target()) else { return Ok(()) };
        self.check_out_files(folder, created, |git, location, written| {
            crate::lfs::bring::rounds(git, location, progress, cancel, |round| {
                crate::submodule_checkout::write_new_files(git, location, commit, written, cancel, round)
            })
        })
    }

    /// Runs `check_out`, which writes files into the empty `folder`, and puts what it wrote into `created`; nothing is left
    /// in there when a checkout that failed later is to stay.
    fn check_out_files(
        &self,
        folder: &SubmoduleFolder,
        created: &mut Created,
        check_out: impl FnOnce(&Git, &RepositoryLocation, &mut crate::submodule_checkout::Written) -> Result<Vec<String>>,
    ) -> Result<()> {
        let location = self.open_submodule(folder)?;
        let mut written = crate::submodule_checkout::Written::default();
        // A panic is an error here: the folder and the repository of this submodule are taken back like those of any
        // failure. Left alone it would unwind past the take-back, and the next initialize would find a submodule that
        // looks populated (its HEAD is at the recorded commit) and write nothing.
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check_out(self, &location, &mut written)))
                .unwrap_or_else(|payload| {
                    let said = payload
                        .downcast_ref::<&str>()
                        .map(|text| text.to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(git_error(
                        format!("fatal: the checkout of the new submodule stopped unexpectedly ({said})"),
                        128,
                    ))
                });
        if written.kept {
            *created = Created {
                notices: std::mem::take(&mut created.notices),
                left_out: std::mem::take(&mut created.left_out),
                ..Created::default()
            };
            return result.map(|notices| created.notices.extend(notices));
        }
        // recorded before the result is looked at: a move that stopped halfway has written some of them
        let note_dirs = |path: &Path, created: &mut Created| {
            let mut at = path.parent();
            while let Some(parent) = at {
                if parent == &**folder || created.dirs.iter().any(|d| d == parent) {
                    break;
                }
                created.dirs.push(parent.to_path_buf());
                at = parent.parent();
            }
        };
        let (files, folders) = written.made.into_parts();
        created.dirs.extend(folders);
        // (the folder of a submodule in it is a folder, below)
        created.checked_out.extend(files.into_iter().filter(|file| !written.folders.contains(&file.path)));
        // the empty folders of the submodules inside it: folders, not files
        for path in written.folders {
            note_dirs(&path, created);
            if !created.dirs.contains(&path) {
                created.dirs.push(path);
            }
        }
        result.map(|notices| created.notices.extend(notices))
    }

    /// A submodule repository that was left behind by `deinit` may have a staged change in its index; checking out
    /// the recorded commit would carry it away, so it is refused. An initialize that was killed between the index and HEAD
    /// staged nothing of the person's: its index is the `recorded` commit.
    fn refuse_staged_changes(&self, gitdir: &Path, recorded: Option<Oid>) -> Result<()> {
        let index = gitdir.join("index");
        if !index.is_file() {
            return Ok(());
        }
        let repo = crate::other_repository::open(gitdir).map_err(|error| {
            error.into_error("update submodules", &format!("the repository of '{}'", gitdir.display()))
        })?;
        let staged = (|| -> std::result::Result<bool, git2::Error> {
            let tree = match repo.head() {
                Ok(head) => Some(head.peel_to_tree()?),
                Err(error) if error.code() == git2::ErrorCode::UnbornBranch => None,
                Err(error) => return Err(error),
            };
            if repo.diff_tree_to_index(tree.as_ref(), None, None)?.deltas().len() == 0 {
                return Ok(false);
            }
            let Some(recorded) = recorded.filter(|_| crate::submodule_unfinished::is_half_initialized(gitdir)) else {
                return Ok(true);
            };
            let target = repo.find_commit(recorded)?.tree()?;
            Ok(repo.diff_tree_to_index(Some(&target), None, None)?.deltas().len() > 0)
        })();
        if staged.unwrap_or(true) {
            return Err(unsupported_error(
                "check out the recorded commit".to_string(),
                format!(
                    "the repository of this submodule ({}) holds staged changes from before it was removed; resolve \
                     them with Git first",
                    gitdir.display()
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn fetch_into_submodule(
        &self,
        folder: &SubmoduleFolder,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        let location = self.open_submodule(folder)?;
        self.fetch_asked_by(Some(false), &location, cancel, progress, None).map(|_| ()).map_err(|error| {
            // A hook of the submodule that refuses the fetch: Git then asks for the missing commit by its id (no
            // reference is updated by that, so the hook may let it pass, and the update goes on). This engine cannot
            // fetch a commit by id, so it says so and changes nothing (the fetch wrote nothing).
            if crate::native_write::hook_failed(&error).is_some() {
                return crate::errors::unsupported_error(
                    "fetch in a submodule",
                    "a hook of the submodule refused the fetch, and Git then fetches the commit by its id, which this engine does not do",
                )
                .context(error);
            }
            unable_to_fetch(error, folder.path())
        })?;
        // (what is read next is read through the folder)
        folder.check()
    }
}

/// The failed fetch in the submodule at `path`, with a line that says in which one: what the server or the connection said
/// names only the address. An error of another kind, or with one inside, goes on as it is: a cancel, a question to the person,
/// a refusal, a file in use, a lock that is held. Those are looked for further up.
fn unable_to_fetch(error: anyhow::Error, path: &str) -> anyhow::Error {
    match error.downcast_ref::<GitError>() {
        Some(git) if error.chain().len() == 1 => {
            git_error(format!("{git}\nUnable to fetch in submodule path '{path}'"), git.exit_code)
        }
        _ => error,
    }
}

pub(crate) fn missing_commit(path: &str, commit: Oid) -> anyhow::Error {
    git_error(
        format!(
            "fatal: Fetched in submodule path '{path}', but it did not contain {commit}. Direct fetching of that \
             commit failed."
        ),
        128,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_on_the_way_to_another_left_one_is_not_named_beside_it() {
        let left = ["a/.git/modules", "a/.git/modules/libs", "a/libs", "a/libs-old", "a/libs/web/notes.txt"];
        let left = left.map(String::from);
        assert_eq!(super::deepest(&left), ["a/.git/modules/libs", "a/libs-old", "a/libs/web/notes.txt"]);
    }

    #[test]
    fn relative_paths_walk_up_and_down() {
        let base = Path::new("C:/work/super/libs/web");
        assert_eq!(
            relative_path(Path::new("C:/work/super/.git/modules/libs/web"), base),
            "../../.git/modules/libs/web"
        );
        assert_eq!(relative_path(base, Path::new("C:/work/super/.git/modules/libs/web")), "../../../../libs/web");
        assert_eq!(relative_path(base, base), "");
    }

    /// What the callers look for in an error is still in it, alone and with a sentence of Git's around it.
    #[test]
    fn a_failed_fetch_in_a_submodule_hides_no_other_kind_of_error() {
        type Kind = (&'static str, fn() -> anyhow::Error, fn(&anyhow::Error) -> bool);
        let kinds: [Kind; 7] = [
            ("cancelled", || crate::Cancelled.into(), crate::is_cancelled),
            ("busy", || crate::errors::busy_error("status", "in use"), |error| crate::busy(error).is_some()),
            (
                "locked",
                || crate::native_write::lock_error("fetch", "HEAD.lock"),
                |error| crate::native_write::lock_held(error).is_some(),
            ),
            ("refused", || crate::network_error::refused("x", "no"), |error| crate::network_refused(error).is_some()),
            ("not done here", || unsupported_error("fetch", "x"), |error| crate::unsupported(error).is_some()),
            ("a file", || std::io::Error::other("in use").into(), |error| error.root_cause().is::<std::io::Error>()),
            ("libgit2", || git2::Error::from_str("no").into(), |error| error.root_cause().is::<git2::Error>()),
        ];
        for (name, make, is_found) in kinds {
            assert!(is_found(&unable_to_fetch(make(), "sub")), "{name}");
            let around = make().context(GitError { message: "fatal: no".to_string(), exit_code: 128 });
            assert!(is_found(&unable_to_fetch(around, "sub")), "{name}, with words around it");
        }
        let plain = unable_to_fetch(git_error("fatal: no", 128), "a/b");
        assert_eq!(plain.to_string(), "fatal: no\nUnable to fetch in submodule path 'a/b'");
        assert_eq!(plain.downcast_ref::<GitError>().unwrap().exit_code, 128);
    }

    /// R1 reviewed on the submodule code: the undo of a failed call must not delete through a link that replaced a folder
    /// it recorded.
    #[cfg(windows)]
    #[test]
    fn the_undo_removes_nothing_through_a_link() {
        let base = std::env::temp_dir().join(format!("simplegit-undo-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), "keep").unwrap();
        // the call made `root/a` and recorded `root/a/victim.txt`; a junction then took the place of `a`
        let mut created = Created::default();
        created.dir(root.join("a"));
        created.file(root.join("a").join("victim.txt"));
        let junction = root.join("a");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(junction.display().to_string().replace('/', "\\"))
            .arg(outside.display().to_string().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let left = created.undo();
        assert!(outside.join("victim.txt").is_file(), "a file outside was removed through the link");
        assert!(!left.others.is_empty(), "the path left alone is named");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Review of `place_submodule`: the staging folder, the rename into place and the removal of the folder follow
    /// `.git/modules`, so a link there is refused before anything is made.
    #[cfg(windows)]
    #[test]
    fn a_modules_folder_that_is_a_link_is_refused() {
        let base = std::env::temp_dir().join(format!("simplegit-modules-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (common, outside) = (base.join("common"), base.join("outside"));
        std::fs::create_dir_all(&common).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(common.join("modules").display().to_string().replace('/', "\\"))
            .arg(outside.display().to_string().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let error = checked_git_dir(&common, "libs/web").unwrap_err();
        assert!(format!("{error:#}").contains("is a link"), "{error:#}");
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none(), "something was made outside");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dot_git_in_any_spelling_is_refused() {
        for refused in [".git", ".GIT", ".git.", ".git ", "git~1", "GIT~1", ".git::$INDEX_ALLOCATION"] {
            assert!(is_dot_git_anywhere(refused), "{refused}");
        }
        for fine in [".gitignore", ".github", "git", "gitx", "a.git"] {
            assert!(!is_dot_git_anywhere(fine), "{fine}");
        }
    }
}

/// The name of the folder a submodule's clone is made in before it is moved into place. It is short on purpose: the clone's
/// files sit at `<name>/.git/...`, and a submodule of a submodule of a submodule is deep in a path that is long already.
fn stage_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(".s{:x}-{:x}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod stage_name_tests {
    use super::stage_name;

    #[test]
    fn the_staging_folder_name_is_short_and_new_every_time() {
        let (first, second) = (stage_name(), stage_name());
        assert_ne!(first, second);
        // it was `.sgd-` and 24 hexadecimal digits (29 characters)
        assert!(first.len() <= 16, "{first}");
    }
}
