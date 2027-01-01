//! Local writes without a Git program: initialise, configure, commit, create, delete, rename and switch branches.
//!
//! Everything here is built on libgit2 and a small amount of our own code where libgit2 is not Git. The decisions
//! behind each rule are in `artifacts/nogit/writes/prototype-verdicts.md`; the short version:
//!
//! - **One writer at a time on disk.** The index is written only through [`index_txn::IndexTxn`], which takes
//!   `index.lock` first (exclusive create, Git's protocol), edits a copy and renames it over `index`. Refs are updated
//!   only with an expected old value (`reference_matching`, create-only `reference`, never `force`). A lock somebody
//!   else holds is never removed, and a stale one is never deleted automatically: the error names the file.
//! - **The write gate (for the caller).** Native status no longer treats a held `index.lock` as "a write is in
//!   progress", so the app's own gate must keep its refreshes and reads away from the repository while one of these
//!   functions runs: take the repository's write lock (`Git::in_write_lock`, the operation tracker) around the call,
//!   hold it until the call returns, and start no status refresh, History read or watcher-triggered refresh in
//!   between. A terminal Git that holds a lock meanwhile makes the call fail with [`Busy`](crate::Busy) or a lock
//!   error; the call never waits for it and never removes its lock.
//! - **Refuse before writing.** What libgit2 cannot do exactly like Git (signing, a commit encoding, `scissors`
//!   cleanup, an `auto` comment character, sparse checkouts, filters, a split or sparse index, a branch in use by
//!   another worktree) is an [`Unsupported`](crate::Unsupported) error that names the setting, raised before the first
//!   file or ref is touched.
//! - **Hooks run, with Git's `sh`** (`hooks`). An active hook and no `sh`: refused before anything is written.
//! - **No maintenance.** Nothing here starts `gc --auto` or `maintenance run --auto`, as Git does after some
//!   commands. Loose objects pile up until Git runs in a terminal (owner decision 8).
//!
//! The functions are synchronous and block: call them from a worker, inside the repository's write lock.

pub(crate) mod abort;
mod base_order;
pub mod branches;
mod capitals;
pub mod checkout_guards;
pub mod commit;
pub(crate) mod cone;
pub mod config;
mod config_syntax;
pub mod config_text;
mod core_fsync;
mod cut_off;
pub(crate) mod declined;
pub(crate) mod discard;
pub(crate) mod first_hooks;
pub mod flush;
pub mod guards;
pub mod half_made;
pub mod hooks;
pub mod identity;
mod index_apart;
pub(crate) mod index_tree;
pub mod index_txn;
pub mod init;
pub mod integrate;
pub mod interrupted_merge;
pub(crate) mod kept_modules;
pub(crate) mod kept_packs;
pub(crate) mod kept_trees;
mod known_objects;
#[cfg(test)]
mod known_objects_tests;
mod large_file;
pub mod leading_link;
pub(crate) mod left_name;
pub(crate) mod leftovers;
pub(crate) mod lfs_conflict;
pub(crate) mod lfs_contents;
pub mod lock_file;
pub mod lock_owner;
mod many_looks;
pub mod marks;
pub mod merge_compute;
pub mod merge_state;
pub(crate) mod new_branch;
pub(crate) mod object_pack;
pub mod path_removal;
pub mod path_rules;
pub mod pick;
mod present;
mod proved_trees;
pub mod refresh;
pub(crate) mod remote_rules;
pub mod rewrite;
pub(crate) mod sharing;
pub mod signing;
pub(crate) mod sparse;
pub(crate) mod sparse_move;
pub mod staging;
pub(crate) mod stand;
pub(crate) mod state_files;
pub mod stopped_switch;
pub(crate) mod stored;
pub(crate) mod submodules_left;
mod takeover;
pub(crate) mod template;
pub(crate) mod tree_paths;
pub mod worktree_guard;
pub(crate) mod worktree_lfs;
pub mod worktree_writer;

pub use crate::ref_store::{head, refs};
pub use branches::{
    BranchDeleted, InterruptedRename, create_branch, delete_branch, finish_interrupted_rename, interrupted_rename,
    rename_branch, switch_branch, switch_branch_with_notices, switch_branch_with_progress,
};
pub(crate) use branches::{large_files_for_switch, switch_branch_in_round};
pub use commit::{CommitOutcome, CommitRequest, commit, commit_as_seen};
pub use config::{ConfigScope, get_config, set_config};
pub use hooks::{HookFailed, HookRun, hook_failed};
pub use init::{init, init_with_step};
pub(crate) use integrate::merge_branch_in_round;
pub use integrate::{merge_branch, merge_branch_with_notices};
pub use path_removal::{Removal, remove_untracked, remove_untracked_in};
pub use rewrite::{squash_commits, undo_commit, undo_commit_agreed};

/// Whether each of `paths` is part of the checkout, for the comparison with `git sparse-checkout check-rules`.
#[doc(hidden)]
pub fn in_sparse_checkout(location: &RepositoryLocation, paths: &[&str]) -> Result<Vec<bool>> {
    let repo = git2::Repository::open(&location.git_directory)?;
    let rules = sparse::Rules::read(&repo, "test")?;
    Ok(paths.iter().map(|path| rules.contains(path.as_bytes())).collect())
}

/// The parts of a repository that a value of `core.fsync` has flushed, for the comparison with Git. `older`:
/// `core.fsyncObjectFiles`, when it is set.
#[doc(hidden)]
pub fn flushed_with(value: &str, older: Option<bool>) -> Vec<&'static str> {
    core_fsync::Wishes::of(value, older.unwrap_or(core_fsync::LOOSE_OBJECTS_UNASKED)).names()
}

/// The words of a command line that no shell reads, for the comparison with Git; or why there are none, as Git says it.
#[doc(hidden)]
pub fn words_of_a_command(line: &str) -> std::result::Result<Vec<String>, &'static str> {
    crate::command_words::split(line).map_err(|why| why.text())
}

/// The orders in which a merge takes the merge bases of two commits, for the comparison with `git merge-base --all`: one,
/// or several when Git's is not known.
#[doc(hidden)]
pub fn orders_of_merge_bases(repo: &Repository, tips: [git2::Oid; 2]) -> Result<Option<Vec<Vec<git2::Oid>>>> {
    merge_compute::orders_of_merge_bases(repo, tips)
}

/// What the end of a merge does with the stash of `--autostash`, for the comparison with `git stash apply <commit>`.
#[doc(hidden)]
pub fn apply_autostash(git: &Git, location: &RepositoryLocation, id: &str) -> Result<crate::model::StashApplyResult> {
    crate::native_stash_apply::apply_commit(
        git,
        location,
        id,
        false,
        crate::native_stash_apply::OnConflict::Refuse,
        None,
        &crate::cancel::Cancel::new(),
        crate::lfs::bring::Round::ONLY,
    )
}

use crate::Git;
use crate::errors::{git_error, unsupported_error};
use crate::model::RepositoryLocation;
use crate::object_id::Format;
use anyhow::Result;
use git2::Repository;
use std::rc::Rc;

/// `folder` with every junction and link in it resolved, in the plain form (no `\\?\`), or as given when it cannot be.
pub(crate) fn resolved_folder(folder: &std::path::Path) -> std::path::PathBuf {
    real_folder(folder).unwrap_or_else(|| folder.to_path_buf())
}

/// [`resolved_folder`], or None when it cannot be resolved.
pub(crate) fn real_folder(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    let canonical = std::fs::canonicalize(folder).ok()?;
    let text = canonical.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Some(std::path::PathBuf::from(format!(r"\\{rest}")));
    }
    Some(match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => std::path::PathBuf::from(rest),
        _ => canonical,
    })
}

/// Where a repository keeps its objects. It is all that the threads of a write open: they read and write contents, and ask for
/// no setting, which is decided before they start, from the repository of the operation. To open a repository reads and
/// parses its settings (`tests/native_openings.rs`).
#[derive(Clone, Debug)]
pub(crate) struct Objects {
    folder: std::path::PathBuf,
    /// Or why it is not known, which every opening then says.
    format: std::result::Result<Format, String>,
}

impl Objects {
    pub(crate) fn of(repo: &Repository) -> Objects {
        let format = Format::of(repo).map_err(|error| error.message().to_string());
        Objects { folder: repo.commondir().join("objects"), format }
    }

    /// A store of the thread's own, with a lock and a cache of its own. It has the alternates of the folder, and finds what
    /// was written before (`tests/native_shared_objects.rs`).
    pub(crate) fn open(&self) -> std::result::Result<git2::Odb<'static>, git2::Error> {
        self.format.as_ref().map_err(|why| git2::Error::from_str(why))?.open_objects(&self.folder)
    }

    /// Where the object `id` is when it is a file of its own in this folder.
    fn file_of(&self, id: git2::Oid) -> std::path::PathBuf {
        let name = id.to_string();
        self.folder.join(&name[..2]).join(&name[2..])
    }

    pub(crate) fn has_file(&self, id: git2::Oid) -> bool {
        std::fs::symlink_metadata(self.file_of(id)).is_ok_and(|object| object.is_file() && object.len() > 0)
    }

    /// Gives the object `id` a new time, which keeps it from a clean-up, where it is a file of its own in this folder. False
    /// where it is none, or the time can't be set: writing it looks everywhere, and makes one.
    ///
    /// A write in libgit2 does that itself. On Windows it opens the file to write into it, for which it takes the mark
    /// "read-only" off each object and puts it back.
    pub(crate) fn make_young(&self, id: git2::Oid) -> bool {
        let mut options = std::fs::File::options();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0x100); // FILE_WRITE_ATTRIBUTES
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(options.read(true), libc::O_NONBLOCK); // (a pipe is no object)
        options.open(self.file_of(id)).and_then(|object| object.set_modified(std::time::SystemTime::now())).is_ok()
    }
}

/// `Repository::find_blob` where there is only the store.
pub(crate) fn find_blob<'o>(
    objects: &'o git2::Odb<'_>,
    id: git2::Oid,
) -> std::result::Result<git2::OdbObject<'o>, git2::Error> {
    let object = objects.read(id)?;
    match object.kind() {
        git2::ObjectType::Blob => Ok(object),
        _ => Err(git2::Error::from_str("the requested type does not match the type in the ODB")),
    }
}

/// The checkout at `workdir` opened by the folder it really is in (see [`resolved_folder`]).
pub(crate) fn open_resolved(workdir: &std::path::Path) -> Result<Repository> {
    Repository::open(resolved_folder(workdir)).map_err(|e| git_error(format!("fatal: {}", e.message()), 128))
}

fn same_folder(a: &std::path::Path, b: &std::path::Path) -> bool {
    let normal = |path: &std::path::Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let text = text.trim_end_matches('/').to_string();
        if cfg!(any(windows, target_os = "macos")) { text.to_lowercase() } else { text }
    };
    normal(a) == normal(b)
}

/// A linked worktree's `.git` file may name its Git folder (and that folder its common folder) through a junction or a
/// folder link; the handle then holds paths that pass through it. The same checkout is opened again by the resolved Git
/// folder, when that gives the same working folder and the same common folder.
fn reopened_through_resolved_folders(repo: Repository, workdir: &std::path::Path) -> Repository {
    let (admin, common) = (repo.path().to_path_buf(), repo.commondir().to_path_buf());
    let (resolved_admin, resolved_common) = (resolved_folder(&admin), resolved_folder(&common));
    if same_folder(&resolved_admin, &admin) && same_folder(&resolved_common, &common) {
        return repo;
    }
    match Repository::open(&resolved_admin) {
        Ok(again)
            if again.workdir().is_some_and(|w| same_folder(&resolved_folder(w), workdir))
                && same_folder(again.commondir(), &resolved_common) =>
        {
            again
        }
        _ => repo,
    }
}

/// A fresh libgit2 handle for one write: the search paths come from the engine's configuration context (never from
/// anything of our own), the checkout is opened at its working folder so that HEAD and the index are the
/// worktree's own, and nothing is cached between writes.
///
/// The settings are those of this moment until the write ends: Git reads them once, too, when it starts, and a hook of the
/// write that changes one changes what comes next (`tests/native_settings_meanwhile.rs`). So the one handle is enough, also for
/// the step under the index lock ([`index_txn::IndexTxn::begin_in`]).
pub(crate) fn open_for_write(git: &Git, location: &RepositoryLocation, operation: &str) -> Result<Rc<Repository>> {
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error(operation.to_string(), reason.reason().to_string()));
    }
    let Some(workdir) = location.worktree_path.as_ref() else {
        return Err(unsupported_error(operation.to_string(), "the repository has no working folder (it is bare)"));
    };
    // The checkout is opened by its resolved path: libgit2 (like every program that asks the system for an exclusive new
    // file) is refused "exists" for a file it makes through a junction or a folder link in some environments, and
    // everything below is derived from what the handle says.
    let workdir = resolved_folder(workdir);
    let repo = open_resolved(&workdir)?;
    let repo = reopened_through_resolved_folders(repo, &workdir);
    let unreadable =
        |e: git2::Error| unsupported_error(operation.to_string(), format!("the configuration cannot be read ({e})"));
    let mut config = repo.config().map_err(unreadable)?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(unsupported_error(operation.to_string(), decline.reason().to_string()));
    }
    // (one snapshot: each question to the live configuration looks at its file again)
    let settings = config.snapshot().map_err(unreadable)?;
    flush::read(&settings, operation)?;
    sharing::read(&repo, &settings, operation)?;
    repo.set_config(&settings).map_err(unreadable)?;
    Ok(Rc::new(repo))
}

/// The index as its file is now, which belongs to no repository: beside an [`index_txn::IndexTxn`], whose repository has the
/// locked one. (`Repository::read_index` would take that away from it.)
pub(crate) fn index_on_disk(repo: &Repository) -> Result<git2::Index> {
    format_of(repo)?.open_index(&repo.path().join("index")).map_err(|e| fatal(&e))
}

/// The format of a repository's object ids; one that is not known here ends the write before it starts.
pub(crate) fn format_of(repo: &Repository) -> Result<Format> {
    Format::of(repo).map_err(|e| fatal(&e))
}

/// A git2 error as Git would word a failed command (exit 128), or the refusal of a tree with two entries of one name in
/// the person's words ([`duplicate_entries`]).
pub(crate) fn fatal(error: &git2::Error) -> anyhow::Error {
    if let Some(refusal) = crate::errors::match_limit("do this", error) {
        return refusal;
    }
    if let Some(refusal) = duplicate_entries(error) {
        return git_error(refusal, 128);
    }
    if let Some(why) = refused_index(error) {
        return git_error(format!("The built-in engine can't read the list of staged files: {why}."), 128);
    }
    git_error(format!("fatal: {}", error.message()), 128)
}

/// Only the checksum of the index is known to be wrong. Git does not look at it when it reads (only `git fsck` does), so
/// `git update-index --force-write-index` writes the index anew, with every entry as it is: a damaged one, too.
pub(crate) const WRONG_CHECKSUM: &str = "the index, Git's list of what is staged, is damaged: its checksum is wrong. In a \
     terminal, `git update-index --force-write-index` writes it anew and keeps what is staged; then look at \
     `git diff --cached`, because the damage can be in one of the entries";

/// The two kinds of index that Git writes when it is told to and this engine doesn't read, and what helps. (Not
/// `git sparse-checkout reapply --no-sparse-index`: that also deletes ignored files in the folders outside.)
const SPARSE_INDEX: &str = "the index, Git's list of what is staged, is a sparse index: it has whole folders as single entries. \
     In a terminal, `git config --worktree index.sparse false` and then `git update-index --force-write-index` write every file \
     into it. What is staged, your files and the sparse checkout stay as they are";
pub(crate) const SPLIT_INDEX: &str = "the index, Git's list of what is staged, is a split index: it is in two files. In a terminal, \
     `git config core.splitIndex false` and then `git update-index --no-split-index` make it one file. What is staged stays as \
     it is";

/// Why `index` is of a kind that is not read, and what helps.
pub(crate) fn kind_not_read(index: &crate::index::IndexFile) -> Option<&'static str> {
    let kinds = [("link", SPLIT_INDEX), ("sdir", SPARSE_INDEX)];
    kinds.into_iter().find(|(extension, _)| index.has_extension(extension)).map(|(_, why)| why)
}

/// What a refused index means and what helps (`tests/native_index_damaged.rs` does it, with Git); `None` for any other error,
/// and for an index of a kind that nobody here knows. For a refused entry libgit2 says neither which nor why:
/// Git reads an index with a name that can stand for `.git`, whatever `core.protectNTFS` says.
pub(crate) fn refused_index(error: &git2::Error) -> Option<&'static str> {
    const DAMAGED: &str = "the index, Git's list of what is staged, is damaged, and its entries can't be read. Delete the file \
         `index` in the repository's Git folder and run `git reset`: your files stay as they are, but what was staged is lost";
    if let Some(name) = error.message().strip_prefix("unsupported mandatory extension: '") {
        // (four letters are an extension; anything else is what follows an entry too few)
        let letters = name.bytes().take_while(u8::is_ascii_alphabetic).count();
        return match &name[..letters] {
            "link" => Some(SPLIT_INDEX),
            "sdir" => Some(SPARSE_INDEX),
            _ => (letters != 4).then_some(DAMAGED),
        };
    }
    Some(match error.message().strip_prefix("invalid data in index - ")? {
        "calculated checksum does not match expected" => WRONG_CHECKSUM,
        "invalid entry" => {
            "the index is damaged, or a file in it has an invalid name, or one that can stand for Git's own folder, such as `git~1` \
             or `.git `. If `git status` fails too, or lists what is not so, delete the file `index` in the repository's Git folder \
             and run `git reset`: your files stay as they are, but what was staged is lost"
        }
        // (libgit2 says it for version 4 only, where a path is written as what differs from the one before)
        "unreasonable path length" => {
            "a path in it has more than 4,095 bytes, and the index has version 4, in which this engine reads none so long. In a \
             terminal, `git update-index --index-version 2` writes it in a version without that limit and keeps what is staged"
        }
        "insufficient buffer space"
        | "ran out of data while parsing"
        | "header entries changed while parsing"
        | "extension is truncated"
        | "incorrect header signature"
        | "buffer size does not match index footer size" => DAMAGED,
        _ => return None,
    })
}

/// [`refused_index`] for the index file at `path`.
pub(crate) fn why_unreadable(path: &std::path::Path, ids: Format) -> Option<&'static str> {
    let mut bytes = crate::held_file::read(path).ok()?;
    refused_index(&ids.new_index().ok()?.read_from(&mut bytes).err()?)
}

/// libgit2 (1.9.8 and later) refuses to read a tree that lists one name twice ("failed to parse tree: duplicate entries -
/// <name>"), such as a link and a folder both called `a`: checked out, the folder's files can be written through the
/// link, outside the working folder. Git reads such a tree and checks it out (its fsck only warns, `duplicateEntries`),
/// so this is a known difference from Git (docs/ARCHITECTURE.md). The refusal in the person's words, or `None` for any
/// other error.
pub(crate) fn duplicate_entries(error: &git2::Error) -> Option<String> {
    let rest = error.message().strip_prefix("failed to parse tree: duplicate entries")?;
    let name = rest.strip_prefix(" - ").map(str::trim).filter(|name| !name.is_empty());
    let what = name.map_or_else(|| "the same name".to_string(), |name| format!("the name \"{name}\""));
    Some(format!(
        "This commit has a folder that lists {what} twice, for example as a link and as a folder. Git never makes such \
         a commit, and checking it out could write files outside the working folder, so the built-in engine does not \
         check it out."
    ))
}

/// Whether a libgit2 error means "somebody else holds a lock".
pub(crate) fn is_locked(error: &git2::Error) -> bool {
    error.code() == git2::ErrorCode::Locked
}

/// A write that did not start because another program holds a lock the write needs (an `index.lock` or a ref lock).
/// Nothing was changed and the other program's lock was left alone; the caller shows the message and may try again.
/// [`lock_held`] finds it in an `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHeld {
    /// What was asked ("commit", "switch branches").
    pub operation: String,
    /// The lock file that exists, as a path inside the repository.
    pub lock: String,
    /// The folder it is in, where that is known: in a linked worktree a person would look in the wrong one.
    pub folder: Option<std::path::PathBuf>,
}

impl LockHeld {
    /// "HEAD.lock exists"; two locks are named together ("HEAD.lock and index.lock exist").
    pub(crate) fn what(&self) -> String {
        format!("{} {}", self.lock, if self.lock.contains(" and ") { "exist" } else { "exists" })
    }

    /// What to do about a lock that nobody holds any more.
    pub(crate) fn advice(&self) -> String {
        let (what, is) = if self.lock.contains(" and ") { ("those files", "they are") } else { ("that file", "it is") };
        let remove = match &self.folder {
            // (as this system writes a path, without the separator at its end)
            Some(folder) => {
                let folder: std::path::PathBuf = folder.components().collect();
                format!("remove {what} from the folder {}", folder.display())
            }
            None => format!("remove {what}"),
        };
        format!(
            "If {is} still there after a minute, and no other window of this app, terminal or editor is working in this \
             repository, a program that ended has left {what} behind: {remove}."
        )
    }
}

impl std::fmt::Display for LockHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Another program is using this repository, so the attempt to {} did not go ahead and nothing was changed{} ({}). \
             Try again in a moment. {}",
            self.operation,
            // (the fetch of a pull is done, and what it brought stays)
            if self.operation == "pull" { " beyond the fetch" } else { "" },
            self.what(),
            self.advice()
        )
    }
}

impl std::error::Error for LockHeld {}

pub fn lock_held(error: &anyhow::Error) -> Option<&LockHeld> {
    error.chain().find_map(|cause| cause.downcast_ref::<LockHeld>())
}

/// The size of a file as the index has it: 32 bits, and never 0 for a file that has content, as 0 says that the entry was not
/// compared. Git writes 2 GiB there for 4, 8, ... GiB (tests/native_status_lfs.rs).
pub(crate) fn size_in_the_index(length: u64) -> u32 {
    match length as u32 {
        0 if length != 0 => 1 << 31,
        size => size,
    }
}

/// A write that stopped after it had changed files: what is done, what is not, and what to do. The caller must refresh
/// everything it shows, and offer to try again (a second attempt finishes what the first started). [`partial_write`]
/// finds it in an `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialWrite {
    /// What was asked ("switch branches").
    pub operation: String,
    /// What happened and what state the repository is in, in words for the user: sentences of their own.
    pub detail: String,
}

impl PartialWrite {
    /// `detail` follows a full stop, so its first letter is a capital one, and the mark before Git's words goes. (It begins
    /// with words of ours, never with the name of a file.)
    pub(crate) fn new(operation: &str, detail: &str) -> PartialWrite {
        let detail = crate::lfs::http::capital(detail.strip_prefix("fatal: ").unwrap_or(detail));
        PartialWrite { operation: operation.to_string(), detail }
    }
}

impl std::fmt::Display for PartialWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The attempt to {} stopped halfway. {}", self.operation, self.detail)
    }
}

impl std::error::Error for PartialWrite {}

/// The person cancelled a merge while its commit was not made yet: the merged files are in place and the merge is in
/// progress. A [`PartialWrite`] still (`partial_write` finds it), and no failure to the one who asked for the stop.
#[derive(Debug)]
pub struct MergeCancelled(pub(crate) PartialWrite);

impl std::fmt::Display for MergeCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for MergeCancelled {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// Whether `error` is a merge that a Cancel stopped before its commit ([`MergeCancelled`]).
pub fn merge_cancelled_before_commit(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<MergeCancelled>())
}

pub fn partial_write(error: &anyhow::Error) -> Option<&PartialWrite> {
    error.chain().find_map(|cause| cause.downcast_ref::<PartialWrite>())
}

pub(crate) fn partial_error(operation: &str, detail: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(PartialWrite::new(operation, &detail.into()))
}

pub(crate) fn lock_error(operation: &str, lock: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(LockHeld { operation: operation.to_string(), lock: lock.into(), folder: None })
}

/// [`lock_error`] for a lock in the Git folder `git_dir`.
pub(crate) fn lock_error_in(git_dir: &std::path::Path, operation: &str, lock: impl Into<String>) -> anyhow::Error {
    let folder = Some(git_dir.to_path_buf());
    anyhow::Error::new(LockHeld { operation: operation.to_string(), lock: lock.into(), folder })
}

/// Refuses, before `operation` changes anything, when another program holds the lock of one of the state files `names`
/// that it will write at its end. A lock taken later is told by [`why`] in the words of that write.
pub(crate) fn state_files_free(git_dir: &std::path::Path, operation: &str, names: &[&str]) -> anyhow::Result<()> {
    let held = names.iter().map(|name| format!("{name}.lock"));
    match held.into_iter().find(|lock| left_name::is_held(&git_dir.join(lock))) {
        Some(lock) => Err(lock_error_in(git_dir, operation, lock)),
        None => Ok(()),
    }
}

/// The cause of a write that stopped after a change, for a longer message: a lock's own text says that nothing was changed.
pub(crate) fn why(error: &anyhow::Error) -> String {
    match lock_held(error) {
        Some(held) => format!("another program is using this repository ({})", held.what()),
        None => error.to_string().trim_end().trim_end_matches('.').to_string(),
    }
}

/// What a failpoint hook answers for a step: `None` lets it run, `Some(false)` fails it, `Some(true)` dies there.
#[doc(hidden)]
pub type FailpointHook = Box<dyn FnMut(&str) -> Option<bool>>;

thread_local! {
    static FAILPOINT: std::cell::RefCell<Option<FailpointHook>> = const { std::cell::RefCell::new(None) };
}

/// Test support: `hook` is asked at every named step of a branch write (`"rename:new-ref"`, `"create:head"`, ...) on
/// this thread. `Some(false)` makes that step fail as if the file system had refused it; `Some(true)` makes the
/// process "die" there (a panic that leaves lock and temporary files as they are, with no clean-up). `None` removes it.
#[doc(hidden)]
pub fn set_failpoint(hook: Option<FailpointHook>) {
    FAILPOINT.with(|slot| *slot.borrow_mut() = hook);
}

/// A failpoint hook is set on this thread (a test): code that would run its steps on other threads, which do not see
/// the hook, runs them in order on this one instead.
pub(crate) fn failpoint_armed() -> bool {
    FAILPOINT.with(|slot| slot.borrow().is_some())
}

/// The step `name` is about to run: an injected failure, or a death.
pub(crate) fn failpoint(name: &str) -> std::io::Result<()> {
    // (what has the name of a file in it is a step of that file)
    if name.bytes().filter(|byte| *byte == b':').count() == 1 {
        marks::mark(name);
    }
    let answer = FAILPOINT.with(|slot| slot.borrow_mut().as_mut().and_then(|hook| hook(name)));
    match answer {
        None => Ok(()),
        Some(false) => Err(std::io::Error::other(format!("injected failure at {name}"))),
        Some(true) => panic!("the process died at {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_follows_stopped_halfway_is_a_sentence() {
        for (cause, said) in [
            (
                "the disk is full (no space left). The copy is kept.",
                "The disk is full (no space left). The copy is kept.",
            ),
            ("fatal: cannot write HEAD", "Cannot write HEAD"),
            ("Some files were written.", "Some files were written."),
            ("'a.txt' is gone", "'a.txt' is gone"),
            ("", ""),
        ] {
            let error = partial_error("merge", cause);
            assert_eq!(error.to_string(), format!("The attempt to merge stopped halfway. {said}"));
        }
    }

    /// What the threads say of an object is what the repository says: there, missing, or of another kind.
    #[test]
    fn a_store_says_of_an_object_what_the_repository_says() {
        for ids in [Format::Sha1, Format::Sha256] {
            let folder = std::env::temp_dir().join(format!("sgd-store-says-{ids:?}-{}", std::process::id()));
            let mut options = git2::RepositoryInitOptions::new();
            options.bare(true).object_format(ids.to_git2());
            let repo = Repository::init_opts(&folder, &options).unwrap();
            let (blob, tree) = (repo.blob(b"text").unwrap(), repo.treebuilder(None).unwrap().write().unwrap());
            let missing = ids.hash(git2::ObjectType::Blob, b"another").unwrap();
            let store = Objects::of(&repo).open().unwrap();
            assert_eq!(find_blob(&store, blob).unwrap().data(), b"text");
            for id in [tree, missing] {
                let (theirs, ours) = (repo.find_blob(id).err().unwrap(), find_blob(&store, id).err().unwrap());
                assert_eq!(ours.message(), theirs.message());
            }
            // (what is written after the store was opened is found, too)
            let later = repo.blob(b"later").unwrap();
            assert_eq!(find_blob(&store, later).unwrap().data(), b"later");
            drop((store, repo));
            let _ = std::fs::remove_dir_all(&folder);
        }
    }
}
