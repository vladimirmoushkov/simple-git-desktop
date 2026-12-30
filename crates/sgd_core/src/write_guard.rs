//! Which writes may run in a repository with SHA-256 object names, and in one that keeps its references in a reftable.
//! [`PROVEN_WITH_SHA256`] and [`PROVEN_WITH_REFTABLE`] are the one place that decides: a write that is not in the list is
//! refused by name, before it waits for the lock and before it changes anything.
//!
//! Every write to an existing repository goes through `Git::in_write_lock` and has to say which [`WriteKind`] it is, so a new
//! one cannot be left out. `tests/sha256_write_guard.rs` calls each of them in both. Other repositories
//! met under that lock (a submodule, the target of a push) are opened by [`crate::other_repository::open`], which has a
//! check of its own; a new repository is SHA-1, a clone has the format of its source, and libgit2 refuses to fetch from one
//! format into the other.
//!
//! The same for objects that Git reads in the place of the recorded ones: libgit2 follows no `git replace`, so a merge, a
//! switch or an undo would work with other trees and parents than Git and report success. [`PROVEN_WITH_REPLACED`] lists the
//! writes that read no object that matters. `info/grafts` gives commits other parents only, and libgit2 does follow it:
//! [`PROVEN_WITH_GRAFTS`] is longer.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use crate::process::unsupported_error;
use crate::state::Formats;
use anyhow::Result;
use std::path::{Path, PathBuf};

/// A write to an existing repository, as the person asked for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteKind {
    Stage,
    Unstage,
    StageLines,
    TakeConflictSide,
    Commit,
    UndoCommit,
    Squash,
    Switch,
    CreateBranch,
    DeleteBranch,
    Merge,
    CherryPick,
    ContinueCherryPick,
    SkipCherryPick,
    AbortCherryPick,
    AbortMerge,
    Stash,
    ApplyStash,
    DropStash,
    Discard,
    UndoDiscard,
    AddWorktree,
    MoveWorktree,
    LockWorktree,
    UnlockWorktree,
    RemoveWorktree,
    Fetch,
    Pull,
    Push,
    RewriteRemote,
    SaveRemote,
    InitializeSubmodules,
    CheckOutRecordedSubmodules,
    CheckOutLatestSubmodule,
    SyncSubmoduleUrl,
    AddSubmodule,
    RemoveSubmodule,
    ApplySpeedUp,
    RemoveSpeedUp,
    TurnOffGitSpeedUps,
    DownloadLargeFiles,
}

/// The writes a twin test has shown to leave a SHA-256 repository as Git 2.56 leaves it
/// (`tests/native_sha256_writes.rs`, and `with_sha256_names` in the test programs of these writes).
const PROVEN_WITH_SHA256: &[WriteKind] = &[
    WriteKind::Fetch,
    WriteKind::Pull,
    WriteKind::Push,
    WriteKind::RewriteRemote,
    WriteKind::Squash,
    WriteKind::Stage,
    WriteKind::Unstage,
    WriteKind::StageLines,
    WriteKind::Commit,
    WriteKind::UndoCommit,
    WriteKind::Switch,
    WriteKind::CreateBranch,
    WriteKind::DeleteBranch,
    WriteKind::Stash,
    WriteKind::ApplyStash,
    WriteKind::DropStash,
    WriteKind::Discard,
    WriteKind::UndoDiscard,
    WriteKind::TakeConflictSide,
    WriteKind::AbortMerge,
    WriteKind::Merge,
    WriteKind::CherryPick,
    WriteKind::ContinueCherryPick,
    WriteKind::SkipCherryPick,
    WriteKind::AbortCherryPick,
    WriteKind::DownloadLargeFiles,
];

/// The writes a twin test has shown to leave a repository with a reftable as Git 2.56 leaves it. None yet.
const PROVEN_WITH_REFTABLE: &[WriteKind] = &[];

/// The writes that leave a repository with replaced objects as Git 2.56 leaves it, whichever object is replaced: they read
/// none, or none whose replacement could change the result (`tests/sha256_write_guard.rs`). Staging is not here: with
/// `core.autocrlf` it looks at the line ends of the staged file, which can be replaced. Nor is deleting a branch, which asks
/// whether it is merged.
const PROVEN_WITH_REPLACED: &[WriteKind] = &[
    WriteKind::CreateBranch,
    WriteKind::MoveWorktree,
    WriteKind::LockWorktree,
    WriteKind::UnlockWorktree,
    WriteKind::SaveRemote,
    WriteKind::SyncSubmoduleUrl,
    WriteKind::TurnOffGitSpeedUps,
];

/// The writes that leave a repository with grafted commits as Git leaves it, or refuse by name what they do not do there
/// (`tests/sha256_write_guard.rs`). Dropping a stash is not here: Git refuses one whose commit was grafted.
const PROVEN_WITH_GRAFTS: &[WriteKind] = &[
    WriteKind::Stage,
    WriteKind::Unstage,
    WriteKind::StageLines,
    WriteKind::TakeConflictSide,
    WriteKind::Commit,
    WriteKind::UndoCommit,
    WriteKind::Squash,
    WriteKind::Switch,
    WriteKind::CreateBranch,
    WriteKind::DeleteBranch,
    WriteKind::Merge,
    WriteKind::CherryPick,
    WriteKind::ContinueCherryPick,
    WriteKind::SkipCherryPick,
    WriteKind::AbortCherryPick,
    WriteKind::AbortMerge,
    WriteKind::DownloadLargeFiles,
    WriteKind::Stash,
    WriteKind::ApplyStash,
    WriteKind::AddWorktree,
    WriteKind::MoveWorktree,
    WriteKind::LockWorktree,
    WriteKind::UnlockWorktree,
    WriteKind::RemoveWorktree,
    WriteKind::Fetch,
    WriteKind::Pull,
    WriteKind::Push,
    WriteKind::RewriteRemote,
    WriteKind::SaveRemote,
    WriteKind::InitializeSubmodules,
    WriteKind::CheckOutRecordedSubmodules,
    WriteKind::CheckOutLatestSubmodule,
    WriteKind::SyncSubmoduleUrl,
    WriteKind::AddSubmodule,
    WriteKind::RemoveSubmodule,
    WriteKind::TurnOffGitSpeedUps,
];

/// The writes that change no reference and read no branch's: the only ones where `packed-refs` is not in order
/// ([`crate::ref_store::packed_order`]).
const WITHOUT_REFERENCES: &[WriteKind] = &[
    WriteKind::Stage,
    WriteKind::Unstage,
    WriteKind::StageLines,
    WriteKind::TakeConflictSide,
    WriteKind::MoveWorktree,
    WriteKind::LockWorktree,
    WriteKind::UnlockWorktree,
    WriteKind::SaveRemote,
    WriteKind::SyncSubmoduleUrl,
    WriteKind::TurnOffGitSpeedUps,
];

/// What Git reads in the place of recorded objects, and whether the references can be told from `packed-refs`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Substituted {
    /// `git replace` left something, or it cannot be told.
    pub replaced: bool,
    /// `info/grafts` has something, or it cannot be told.
    pub grafts: bool,
    /// `packed-refs` is not in order.
    pub disordered: bool,
    /// A configuration file has an `includeIf` that is not followed ([`crate::native::unfollowed_condition`]).
    pub condition: bool,
}

/// The reason, read from the repository with this common folder; None when there is none or it cannot be opened (the
/// write itself then says why). `opened`: a repository that this same operation has just opened, so that its configuration
/// need not be read a second time. `outside`: the configuration files outside the repository, when they are known.
fn unfollowed_condition(
    common: &Path,
    opened: Option<&git2::Repository>,
    outside: Option<&[PathBuf]>,
) -> Option<String> {
    if outside.is_some_and(|outside| includes_nothing(common, outside)) {
        return None;
    }
    let config = match opened.filter(|repository| is_as_opened_by_its_folder(repository)) {
        Some(repository) => repository.config(),
        None => git2::Repository::open(common).and_then(|repository| repository.config()),
    };
    crate::native::unfollowed_condition(&config.ok()?)
}

/// Whether no configuration file has the word `include`: then there is no condition, and no other file that could have one. Most
/// repositories are so, and the few files are read much faster than libgit2 makes a configuration of them. A file that cannot
/// be read says nothing.
fn includes_nothing(common: &Path, outside: &[PathBuf]) -> bool {
    let own = [common.join("config"), common.join("config.worktree")];
    own.iter().chain(outside).all(|file| match crate::held_file::read(file) {
        Ok(text) => !crate::object_id::has_word(&text, b"include"),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    })
}

/// Whether the conditions of `includeIf` are decided for this handle as for one on its common folder: the same Git folder,
/// HEAD, `config.worktree` and working folder. So it is in a main checkout with its own `.git`, and in a bare repository. A
/// linked worktree has all four of its own, a submodule's Git folder does not always lead to its working folder, and
/// a `.git` that is a link is followed only when it is opened itself, which gives the files other names.
/// (`tests::a_condition_is_decided_alike_with_the_open_repository`)
fn is_as_opened_by_its_folder(repository: &git2::Repository) -> bool {
    let Some(folder) = repository.workdir() else {
        return repository.is_bare() && repository.path() == repository.commondir();
    };
    let own = folder.join(".git");
    own == repository.path()
        && own == repository.commondir()
        && std::fs::symlink_metadata(&own).is_ok_and(|entry| entry.is_dir())
}

impl Substituted {
    fn look(common: &Path, opened: Option<&git2::Repository>, outside: Option<&[PathBuf]>) -> Substituted {
        let grafts = match std::fs::metadata(common.join("info").join("grafts")) {
            Ok(file) => !file.is_file() || file.len() > 0,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        };
        let disordered = crate::ref_store::packed_order::check(common).is_err();
        let replaced = crate::ref_store::has_replaced(common).unwrap_or(true);
        let condition = unfollowed_condition(common, opened, outside).is_some();
        Substituted { replaced, grafts, disordered, condition }
    }
}

/// Refuses to work in another repository than the one the write is for (a submodule) when it has replaced objects, or a
/// `packed-refs` that is not in order; `what` names it.
pub(crate) fn refuse_replaced(common: &Path, operation: &str, what: &str) -> Result<()> {
    if crate::ref_store::has_replaced(common).unwrap_or(true) {
        return Err(unsupported_error(
            operation,
            format!("{what} has replaced objects (git replace), which the built-in engine does not follow yet"),
        ));
    }
    crate::ref_store::packed_order::check(common)
}

/// What the app says at a command that [`Git::write_blocked`] disables. These are the one place with these words.
pub const NOT_YET_WITH_SHA256: &str = "Simple Git Desktop can't do this in a repository with SHA-256 object names yet.";
/// As [`NOT_YET_WITH_SHA256`], for references in a reftable.
pub const READ_ONLY_REFTABLE: &str =
    "This repository keeps its references in the reftable format. Simple Git Desktop can only read it for now.";
/// As [`NOT_YET_WITH_SHA256`], for objects that `git replace` replaced.
pub const NOT_YET_WITH_REPLACED: &str =
    "Simple Git Desktop can't do this in a repository with replaced objects (git replace) yet.";
/// As [`NOT_YET_WITH_SHA256`], where `packed-refs` is not in order. The refusal of a write names the lines.
pub const PACKED_REFS_NOT_IN_ORDER: &str = "The list of branches of this repository (packed-refs) has lines Git would not write. Simple Git Desktop changes no branches here. Get a fresh clone, or ask someone who knows Git to look at the file.";
/// As [`NOT_YET_WITH_SHA256`], for commits with other parents in `info/grafts`.
pub const NOT_YET_WITH_GRAFTS: &str =
    "Simple Git Desktop can't do this in a repository with grafted commits (info/grafts) yet.";

/// As [`NOT_YET_WITH_SHA256`], where a configuration file has a condition of `includeIf` that is not followed. The
/// refusal of a write names the file and the condition.
pub const NOT_YET_WITH_CONDITION: &str =
    "Simple Git Desktop can't do this while a Git configuration file has an includeIf condition it does not follow.";

impl WriteKind {
    /// In the words of the refusal: "can't ... yet".
    pub(crate) fn name(self) -> &'static str {
        match self {
            WriteKind::Stage => "stage files",
            WriteKind::Unstage => "unstage files",
            WriteKind::StageLines => "stage or unstage lines",
            WriteKind::TakeConflictSide => "take one side of a conflict",
            WriteKind::Commit => "commit",
            WriteKind::UndoCommit => "undo a commit",
            WriteKind::Squash => "squash commits",
            WriteKind::Switch => "switch branches",
            WriteKind::CreateBranch => "create a branch",
            WriteKind::DeleteBranch => "delete a branch",
            WriteKind::Merge => "merge a branch",
            WriteKind::CherryPick => "cherry-pick",
            WriteKind::ContinueCherryPick => "continue a cherry-pick",
            WriteKind::SkipCherryPick => "skip a commit of a cherry-pick",
            WriteKind::AbortCherryPick => "abort a cherry-pick",
            WriteKind::AbortMerge => "abort a merge",
            WriteKind::Stash => "create a stash",
            WriteKind::ApplyStash => "apply a stash",
            WriteKind::DropStash => "drop a stash",
            WriteKind::Discard => "discard changes",
            WriteKind::UndoDiscard => "undo a discard",
            WriteKind::AddWorktree => "add a worktree",
            WriteKind::MoveWorktree => "move a worktree",
            WriteKind::LockWorktree => "lock a worktree",
            WriteKind::UnlockWorktree => "unlock a worktree",
            WriteKind::RemoveWorktree => "remove a worktree",
            WriteKind::Fetch => "fetch",
            WriteKind::Pull => "pull",
            WriteKind::Push => "push",
            WriteKind::RewriteRemote => "rewrite the remote branch",
            WriteKind::SaveRemote => "save a remote",
            WriteKind::InitializeSubmodules => "initialize submodules",
            WriteKind::CheckOutRecordedSubmodules => "check out the recorded commits of submodules",
            WriteKind::CheckOutLatestSubmodule => "check out the latest commit of a submodule",
            WriteKind::SyncSubmoduleUrl => "sync the address of a submodule",
            WriteKind::AddSubmodule => "add a submodule",
            WriteKind::RemoveSubmodule => "remove a submodule",
            WriteKind::ApplySpeedUp => "speed up Git",
            WriteKind::RemoveSpeedUp => "undo the speed-up of Git",
            WriteKind::TurnOffGitSpeedUps => "turn off Git's speed-ups",
            WriteKind::DownloadLargeFiles => "download LFS files",
        }
    }

    /// What the repository has that this write is not proven for.
    fn missing(self, kept: Formats, substituted: Substituted) -> Option<Unproven> {
        if kept.ids != Format::Sha1 && !PROVEN_WITH_SHA256.contains(&self) {
            Some(Unproven::Sha256)
        } else if kept.tables && !PROVEN_WITH_REFTABLE.contains(&self) {
            Some(Unproven::Reftable)
        } else if substituted.disordered && !WITHOUT_REFERENCES.contains(&self) {
            Some(Unproven::Disordered)
        } else if substituted.replaced && !PROVEN_WITH_REPLACED.contains(&self) {
            Some(Unproven::Replaced)
        } else if substituted.grafts && !PROVEN_WITH_GRAFTS.contains(&self) {
            Some(Unproven::Grafts)
        } else if substituted.condition {
            Some(Unproven::Condition)
        } else {
            None
        }
    }

    /// Whether the built-in engine may do this in a repository of the formats and with what is read in place of its objects.
    fn check(self, kept: Formats, substituted: Substituted, common: &Path) -> Result<()> {
        let what = match self.missing(kept, substituted) {
            None => return Ok(()),
            Some(Unproven::Sha256) => "uses SHA-256 object names, with which the built-in engine does not do this yet",
            Some(Unproven::Reftable) => {
                "keeps its references in a reftable (extensions.refStorage), which the built-in engine does not write yet"
            }
            // (in the words that name the lines; what is in order by now goes on)
            Some(Unproven::Disordered) => {
                crate::ref_store::packed_order::check(common)?;
                return self.check(kept, Substituted { disordered: false, ..substituted }, common);
            }
            Some(Unproven::Replaced) => {
                "has replaced objects (git replace), which the built-in engine does not follow here yet"
            }
            Some(Unproven::Grafts) => {
                "has grafted commits (info/grafts), which the built-in engine does not follow here yet"
            }
            Some(Unproven::Condition) => {
                return match unfollowed_condition(common, None, None) {
                    Some(reason) => Err(unsupported_error(self.name(), format!("{reason}; nothing was changed"))),
                    None => self.check(kept, Substituted { condition: false, ..substituted }, common),
                };
            }
        };
        Err(unsupported_error(self.name(), format!("this repository {what}; nothing was changed")))
    }
}

#[derive(Clone, Copy)]
enum Unproven {
    Sha256,
    Reftable,
    Disordered,
    Replaced,
    Grafts,
    Condition,
}

impl Git {
    /// Why the app offers no `write` in the repository at `location`, or None. For the state of a button, so it reads no
    /// file: it answers from what `Git::open` and the last status found, and None when that is not known. The
    /// write itself is checked again when it runs.
    pub fn write_blocked(&self, location: &RepositoryLocation, write: WriteKind) -> Option<&'static str> {
        let kept = self.known_formats(&location.git_directory).filter(|_| self.is_native())?;
        let substituted = self.inner.state.substituted.lock().unwrap().get(&location.common_directory).copied();
        Some(match write.missing(kept, substituted.unwrap_or_default())? {
            Unproven::Sha256 => NOT_YET_WITH_SHA256,
            Unproven::Reftable => READ_ONLY_REFTABLE,
            Unproven::Disordered => PACKED_REFS_NOT_IN_ORDER,
            Unproven::Replaced => NOT_YET_WITH_REPLACED,
            Unproven::Grafts => NOT_YET_WITH_GRAFTS,
            Unproven::Condition => NOT_YET_WITH_CONDITION,
        })
    }

    /// The check before the wait for the write lock, by the format `Git::open` found and what is read in place of
    /// recorded objects now.
    pub(crate) fn check_write(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if !self.is_native() {
            return Ok(());
        }
        let common = &location.common_directory;
        write.check(self.formats_for(location)?, self.look_for_substituted(common, None), common)
    }

    /// What is read in place of the objects of the repository with this common folder. It is kept for
    /// [`Git::write_blocked`] only: a write looks again. `opened`: see [`unfollowed_condition`].
    pub(crate) fn look_for_substituted(&self, common: &Path, opened: Option<&git2::Repository>) -> Substituted {
        let is_known = self.is_native() && self.config_context().is_active();
        let outside = is_known.then(|| self.shared_config_files());
        let found = Substituted::look(common, opened, outside.as_deref());
        let mut kept = self.inner.state.substituted.lock().unwrap();
        if kept.len() >= 256 {
            kept.clear();
        }
        kept.insert(common.to_path_buf(), found);
        found
    }

    /// The check that counts, once the lock is held: another repository can be in the folder by now, or an object can have
    /// been replaced, so everything is read again.
    pub(crate) fn check_write_again(&self, location: &RepositoryLocation, write: WriteKind) -> Result<()> {
        if !self.is_native() {
            return Ok(());
        }
        self.forget_format(&location.git_directory);
        let common = &location.common_directory;
        write.check(self.formats_for(location)?, self.look_for_substituted(common, None), common)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cancel;

    /// An object that is replaced while a write waits for another one is found under the lock.
    #[test]
    fn what_is_replaced_during_the_wait_counts() {
        let folder = std::env::temp_dir().join(format!("sgd-replaced-wait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let repo = git2::Repository::init(&folder).unwrap();
        let git = Git::native([]);
        // (by hand: `Git::open` sets libgit2 up for one configuration in the whole process)
        let location = RepositoryLocation {
            common_directory: repo.path().to_path_buf(),
            git_directory: repo.path().to_path_buf(),
            worktree_path: Some(folder.clone()),
            is_bare: false,
        };
        std::thread::scope(|scope| {
            let holder = "the first write";
            let first = scope.spawn(|| {
                git.in_write_lock(&location, WriteKind::Commit, &Cancel::new(), Some(holder), || {
                    while git.writes_waiting_behind(&location, holder) == 0 {
                        std::thread::yield_now();
                    }
                    let names = location.common_directory.join("refs").join("replace");
                    std::fs::create_dir_all(&names).unwrap();
                    std::fs::write(names.join("0".repeat(40)), "0").unwrap();
                    Ok(())
                })
            });
            while !git.write_in_progress(&location) && !first.is_finished() {
                std::thread::yield_now();
            }
            let second = git.in_write_lock(&location, WriteKind::Commit, &Cancel::new(), None, || Ok(()));
            let said = format!("{:#}", second.unwrap_err());
            assert!(said.contains("git replace"), "{said}");
            first.join().unwrap().unwrap();
        });
        assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_REPLACED));
        assert_eq!(git.write_blocked(&location, WriteKind::LockWorktree), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Every kind of repository beside every kind of condition: the answer with the handle that is open already is the one
    /// a new handle on the common folder gives.
    #[test]
    fn a_condition_is_decided_alike_with_the_open_repository() {
        let top = std::env::temp_dir().join(format!("sgd-conditions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let top = std::fs::canonicalize(&top).unwrap();
        let slashes = |path: &Path| path.to_str().unwrap().trim_start_matches(r"\\?\").replace('\\', "/");
        let who = git2::Signature::now("Ann", "ann@example.com").unwrap();
        let commit = |repo: &git2::Repository| {
            let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
            repo.commit(Some("HEAD"), &who, &who, "one", &tree, &[]).unwrap();
        };
        let made = |name: &str, bare: bool| {
            let mut options = git2::RepositoryInitOptions::new();
            let _ = options.bare(bare).initial_head("main");
            let repo = git2::Repository::init_opts(top.join(name), &options).unwrap();
            commit(&repo);
            repo
        };
        let linked = |repo: &git2::Repository, name: &str| {
            repo.worktree(name, &top.join(name), None).unwrap();
        };
        let main = made("main", false);
        linked(&main, "linked");
        std::fs::create_dir(top.join("main/folder")).unwrap();
        let bare = made("bare.git", true);
        linked(&bare, "of-bare");
        let named = made("named", false);
        // (a working folder that is named, once as a submodule has it and once without the setting)
        for (name, setting) in [("module", true), ("module-unnamed", false)] {
            let folder = main.path().join("modules").join(name);
            let repo = git2::Repository::init_bare(&folder).unwrap();
            commit(&repo);
            let mut config = repo.config().unwrap();
            config.set_bool("core.bare", false).unwrap();
            if setting {
                config.set_str("core.worktree", &slashes(&top.join(name))).unwrap();
            }
            std::fs::create_dir(top.join(name)).unwrap();
            std::fs::write(top.join(name).join(".git"), format!("gitdir: {}\n", slashes(&folder))).unwrap();
        }
        let here = slashes(&top.join("named"));
        named.config().unwrap().set_str("core.worktree", &here).unwrap();
        #[cfg(unix)]
        {
            std::fs::create_dir(top.join("through")).unwrap();
            std::os::unix::fs::symlink(main.path(), top.join("through/.git")).unwrap();
        }

        // what a condition brings in is itself a condition that is not followed, so that it is seen whether it was
        let unfollowed = "[includeIf \"hostname:somewhere\"]\n\tpath = none\n";
        std::fs::write(top.join("brought"), unfollowed).unwrap();
        let bring =
            |condition: &str| format!("[includeIf \"{condition}\"]\n\tpath = {}\n", slashes(&top.join("brought")));
        let mut texts = vec![String::new(), unfollowed.to_string(), "[include]\n\tpath = ../none\n".to_string()];
        for name in ["main", "linked", "bare.git", "of-bare", "named", "module", "module-unnamed", "through"] {
            texts.push(bring(&format!("gitdir:**/{name}/**")));
            texts.push(bring(&format!("gitdir:**/{name}")));
            texts.push(bring(&format!("onbranch:{name}")));
            texts.push(bring(&format!("worktree:**/{name}")));
            texts.push(bring(&format!("worktree:**/{name}/**")));
        }
        texts.push(bring("gitdir:**/.git"));
        texts.push(bring("gitdir/i:**/MAIN/**"));
        texts.push(bring("worktree/i:**/MAIN"));

        let (mut found, mut spared, mut without_the_word, mut own_is_another, mut rows) = (0, 0, 0, Vec::new(), 0);
        let places =
            ["main", "main/folder", "linked", "bare.git", "of-bare", "named", "module", "module-unnamed", "through"];
        for place in places.into_iter().filter(|place| top.join(place).exists()) {
            let folder = top.join(place);
            let open = || git2::Repository::open_ext(&folder, git2::RepositoryOpenFlags::empty(), [&top]).unwrap();
            let (common, own) = (open().commondir().to_path_buf(), open().path().to_path_buf());
            let before = std::fs::read_to_string(common.join("config")).unwrap();
            for text in &texts {
                // in the repository's file; in the main checkout's config.worktree; in the one of the folder that is open
                for file in ["config", "main", "own"] {
                    let worktree_file = if file == "own" { &own } else { &common }.join("config.worktree");
                    if file == "config" {
                        std::fs::write(common.join("config"), format!("{before}{text}")).unwrap();
                    } else {
                        std::fs::write(
                            common.join("config"),
                            format!("{before}[extensions]\n\tworktreeConfig = true\n"),
                        )
                        .unwrap();
                        std::fs::write(&worktree_file, text).unwrap();
                    }
                    let asked_anew = {
                        let config = git2::Repository::open(&common).and_then(|repository| repository.config());
                        config.ok().and_then(|config| crate::native::unfollowed_condition(&config))
                    };
                    let handle = open();
                    let shown = format!("{place}, {file}: {text}");
                    assert_eq!(unfollowed_condition(&common, Some(&handle), None), asked_anew, "{shown}");
                    assert_eq!(unfollowed_condition(&common, None, None), asked_anew, "{shown}");
                    assert_eq!(unfollowed_condition(&common, None, Some(&[])), asked_anew, "{shown}");
                    without_the_word += usize::from(includes_nothing(&common, &[]));
                    rows += 1;
                    found += usize::from(asked_anew.is_some());
                    spared += usize::from(is_as_opened_by_its_folder(&handle));
                    let of_the_handle = crate::native::unfollowed_condition(&handle.config().unwrap());
                    if of_the_handle != asked_anew {
                        own_is_another.push(shown);
                    }
                    let _ = std::fs::remove_file(&worktree_file);
                }
            }
            std::fs::write(common.join("config"), before).unwrap();
        }
        println!(
            "{rows} rows, {found} with a condition, {spared} with the open repository, {without_the_word} by the text"
        );
        println!("the handle's own answer is another one in {}:\n{}", own_is_another.len(), own_is_another.join("\n"));
        assert!(found > 30 && spared > 100 && without_the_word > 10, "{found}, {spared}, {without_the_word}");
        // the reason for the exceptions
        for place in ["linked", "of-bare"] {
            assert!(own_is_another.iter().any(|shown| shown.starts_with(place)), "{place}");
        }
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// Every file libgit2 reads is asked for the word, in any capitals, and one that cannot be read is not "nothing".
    #[test]
    fn the_word_is_found_in_every_configuration_file() {
        let top = std::env::temp_dir().join(format!("sgd-include-word-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("folder")).unwrap();
        let outside = [top.join("system"), top.join("global")];
        assert!(includes_nothing(&top, &outside), "none of them is there");
        for name in ["config", "config.worktree", "system", "global"] {
            std::fs::write(top.join(name), "[user]\n\tname = Ann\n").unwrap();
        }
        assert!(includes_nothing(&top, &outside));
        for name in ["config", "config.worktree", "system", "global"] {
            for text in ["[include]", "[InCLudeIf \"onbranch:a\"]", "i\n[include"] {
                std::fs::write(top.join(name), text).unwrap();
                assert!(!includes_nothing(&top, &outside), "{name}: {text}");
            }
            std::fs::write(top.join(name), "").unwrap();
        }
        assert!(includes_nothing(&top, &outside) && !includes_nothing(&top, &[top.join("folder")]));
        std::fs::remove_dir_all(&top).unwrap();
    }
}
