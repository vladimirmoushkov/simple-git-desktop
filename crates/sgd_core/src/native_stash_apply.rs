//! `git stash apply [--index]` (and the first half of a pop) without a Git program.
//!
//! A stash commit holds the commit HEAD was at (its first parent), what was staged (its second parent) and the working
//! files (its own tree). The stash's files are merged with what the index holds now, over that first parent
//! ([`merge_compute::compute_with_base`](crate::native_write::merge_compute::compute_with_base)), and the working
//! folder moves from the index's tree to the result, proved and written as for a branch switch ([`prove_move`],
//! [`apply`](crate::native_write::worktree_writer::apply)). So a file that holds something else than the index says
//! stops it with nothing changed (`Your local changes to the following files would be overwritten by merge`).
//!
//! Asked to bring back what was staged, it stages the stash's staged changes again on top of the current index; when
//! one of them does not apply there, none is. Without them the index stays as it was, with the files the stash adds
//! staged. An untracked file that is there is never written over (`<path> already exists, no checkout`). Apart from
//! what is refused by name below, results and refusals are those of `git stash apply`
//! (tests/native_stash_conflict_parity.rs: `applying_a_stash_matches_git`).
//!
//! **A merge that conflicts** is laid out as a branch's ([`worked_tree`]), between `Updated upstream` and `Stashed changes`:
//! the conflicting files have markers and their three stages, and everything else the merge made is staged and stays so.
//! What was staged in the stash does not come back as staged (Git: "Index was not unstashed."), the untracked files do. No
//! operation is in progress then: there is no `MERGE_HEAD`, and the entry stays in the list, also for a pop. Different from
//! Git, an untracked file in the way stops everything before the first change; Git writes the conflicts first.
//!
//! **A file that is in both halves of the stash**, the working one and the untracked one ([`in_both_halves`]), is taken for
//! the untracked file it was. Git cannot put such a stash back.
//!
//! **Refused by name, before anything changes:** a merge the computation does not reproduce exactly (its `reason` is named), a staged change of the stash to a text
//! that is another one in the index (Git may still apply it by its context; this engine does not guess), one that the
//! index has already and that Git may stage a second time (see [`may_apply_again`]), a staged line with white space that
//! `apply.whitespace` may change,
//! some untracked files of the stash with others already there, assume-unchanged or skip-worktree or intent-to-add
//! entries, a sparse checkout, a path that changes between a submodule and a file or link, a submodule the stash and the
//! index both changed.
//!
//! **A submodule** is a commit in the index and a folder. As with Git, the stash can move the commit; the folder and
//! everything in it stay as they are (see [`settle_submodules`]).
//!
//! The order, and what each stop leaves: everything that can refuse, and the proof, change nothing. The files come
//! next; a stop after the first file says so and keeps the index as it was (the paths read as changes of the person's,
//! none is lost). The index is saved last; a stop there says that the files are in place and the index is not.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose};
use crate::errors::{git_error, unsupported_error};
use crate::lfs::bring;
use crate::links::is_link;
use crate::model::{RepositoryLocation, StashApplyResult, StashEntry};
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::commit::transaction_line;
use crate::native_write::declined;
use crate::native_write::hooks::{HookSet, RefTransaction, forget_auto_merge, index_changed};
use crate::native_write::identity::{self, Role};
use crate::native_write::index_txn::{IndexTxn, PushedOut};
use crate::native_write::integrate::{set_stages, stage_paths, worked_tree};
use crate::native_write::kept_trees::{self, Folder, Trees};
use crate::native_write::marks::mark;
use crate::native_write::merge_compute::{self, MergedEntry};
use crate::native_write::merge_state::{self, Labels};
use crate::native_write::refs::HeadState;
use crate::native_write::sparse_move::{self, Border, Conflicts};
use crate::native_write::tree_paths::TreePaths;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move_across};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use anyhow::Result;
use git2::{IndexEntry, IndexTime, ObjectType, Oid, Repository, Signature, Time, TreeWalkMode, TreeWalkResult};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

const OP: &str = "apply a stash";
const WORDING: Wording = Wording {
    verb: "merge",
    keep_advice: "Please commit your changes or stash them before you merge.",
    move_advice: "Please move or remove them before you merge.",
    during: "the stash was being applied",
    ..Wording::SWITCH
};
const GITLINK: u32 = 0o160000;

fn nothing_changed(cause: impl std::fmt::Display) -> anyhow::Error {
    git_error(format!("fatal: {cause}; nothing was changed"), 128)
}

/// A named step: an injected failure before anything changed is a failure that changed nothing.
fn step(name: &str) -> Result<()> {
    failpoint(name).map_err(nothing_changed)
}

fn entry_of(path: &str, id: Oid, mode: u32) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

/// Bringing the staged state back makes Git reset the index first (`git reset`): ORIG_HEAD at HEAD and a line in HEAD's
/// reflog, as `git reset` writes them (before the merge is tried, so a refusal leaves them too).
///
/// Each is announced to `reference-transaction`, and then twice that AUTO_MERGE goes. A hook that refuses one of them ends
/// this reset and not the apply, as with Git; only a cancelled call stops.
fn log_index_reset(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    head: Option<Oid>,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> Result<()> {
    let head_state = HeadState::read(repo)?;
    let config = crate::config_value::as_they_are(repo);
    let logging = config.as_ref().ok().and_then(|c| c.get_string("core.logallrefupdates").ok());
    if let Some(head_id) = head {
        let config = config.map_err(|e| native_write::fatal(&e))?;
        let committer = identity::signature(
            git,
            Role::Committer,
            &crate::native_stash_push::stash_ident(git, &config, Role::Committer)?,
        )?;
        let git_dir = &location.git_directory;
        let ids = Format::of_id(head_id);
        let reset = (|| -> Result<()> {
            let before = repo.refname_to_id("ORIG_HEAD").ok();
            let orig_head = RefTransaction::new(transaction_line(ids, before, Some(head_id), "ORIG_HEAD"));
            let told = orig_head.announce(hooks, cancel)?;
            crate::ref_store::record_orig_head(git_dir, head_id);
            told.committed();
            let (on_branch, moved) = match &head_state {
                HeadState::Branch { name, .. } => {
                    (true, RefTransaction::head_update(Some(head_id), head_id, &format!("refs/heads/{name}")))
                }
                _ => (false, RefTransaction::new(transaction_line(ids, Some(head_id), Some(head_id), "HEAD"))),
            };
            let told = moved.announce(hooks, cancel)?;
            crate::ref_store::record_reset_line(git_dir, head_id, on_branch, &logging, &committer);
            told.committed();
            forget_auto_merge(git_dir, ids, hooks, cancel)?;
            forget_auto_merge(git_dir, ids, hooks, cancel)
        })();
        if let Err(error) = reset
            && crate::cancel::is_cancelled(&error)
        {
            return Err(error);
        }
    }
    Ok(())
}

fn head_tree_of(repo: &Repository) -> Option<Oid> {
    let id = repo.head().ok()?.target()?;
    Some(repo.find_commit(id).ok()?.tree_id())
}

/// Git says so after any failed merge of an apply with `--index`.
fn with_index_note(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<crate::errors::GitError>() {
        Some(e) if e.exit_code == 1 && e.message.contains("would be overwritten") => {
            git_error(format!("{}\nIndex was not unstashed.", e.message), 1)
        }
        _ => error,
    }
}

/// Every blob of a tree: path, mode, id (submodules and links are listed too; the caller decides).
fn flatten(repo: &Repository, tree: Oid) -> Result<BTreeMap<String, (Oid, u32)>> {
    let tree = repo.find_tree(tree).map_err(|e| native_write::fatal(&e))?;
    let mut out = BTreeMap::new();
    let mut bad: Option<String> = None;
    tree.walk(TreeWalkMode::PreOrder, |dir, entry| {
        if entry.kind() == Some(ObjectType::Tree) {
            return TreeWalkResult::Ok;
        }
        match entry.name().ok() {
            Some(name) => {
                out.insert(format!("{dir}{name}"), (entry.id(), entry.filemode() as u32));
            }
            None => bad = Some(String::from_utf8_lossy(entry.name_bytes()).into_owned()),
        }
        TreeWalkResult::Ok
    })
    .map_err(|e| native_write::fatal(&e))?;
    refuse_no_text(bad)?;
    Ok(out)
}

fn refuse_no_text(name: Option<String>) -> Result<()> {
    let Some(name) = name else { return Ok(()) };
    Err(unsupported_error(OP, format!("a name that is not text ({name}) is in the stash; nothing was changed")))
}

/// Refuses a stash when a folder in one of `trees` cannot be read or a name there is not text, also where the stash changes
/// nothing of it. A folder that is there more than once is read once.
fn refuse_unreadable(repo: &Repository, trees: [Oid; 2]) -> Result<()> {
    let mut read: HashSet<Oid> = HashSet::new();
    let mut waiting = trees.to_vec();
    let mut bad: Option<String> = None;
    let store = Trees::of(repo).map_err(|e| native_write::fatal(&e))?;
    while let Some(id) = waiting.pop() {
        if !read.insert(id) {
            continue;
        }
        Folder::open(repo, &store, id).map_err(|e| native_write::fatal(&e))?.for_each(|name, folder| {
            waiting.extend(folder);
            if std::str::from_utf8(name).is_err() {
                bad = Some(String::from_utf8_lossy(name).into_owned());
            }
        });
    }
    refuse_no_text(bad)
}

/// A staged change of a file that the stash does not write, over a file with changes that are not staged: Git writes the files
/// of the stash and stops at the index then ("Entry 'x' not uptodate"), with a part of it staged.
fn refuse_changed_under_staged(
    txn: &IndexTxn,
    staged: &BTreeMap<String, Option<(Oid, u32)>>,
    moves: &[Change],
) -> Result<()> {
    let written: BTreeSet<&str> = moves.iter().map(|change| change.path.as_str()).collect();
    let mut options = git2::DiffOptions::new();
    options.disable_pathspec_match(true);
    let mut any = false;
    for (path, target) in staged.iter().filter(|(path, _)| !written.contains(path.as_str())) {
        let now = txn.index.get_path(Path::new(path), 0).map(|entry| (entry.id, entry.mode));
        if now.is_some() && now != *target {
            options.pathspec(path.as_str()).map_err(|e| native_write::fatal(&e))?;
            any = true;
        }
    }
    if !any {
        return Ok(());
    }
    let diff =
        txn.repo.diff_index_to_workdir(Some(&txn.index), Some(&mut options)).map_err(|e| native_write::fatal(&e))?;
    let changed: Vec<String> = diff
        .deltas()
        .filter(|delta| delta.status() != git2::Delta::Deleted && delta.old_file().mode() != git2::FileMode::Commit)
        .filter_map(|delta| delta.old_file().path_bytes().map(|path| String::from_utf8_lossy(path).into_owned()))
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    Err(unsupported_error(
        OP,
        format!(
            "it has staged changes of files that you have changed since ({}); nothing was changed. Commit or discard your \
             changes of them first",
            changed.join(", ")
        ),
    ))
}

/// The settings `git apply` reads.
struct PatchSettings {
    /// `apply.whitespace`, when it changes or refuses white space (Git's own default only warns).
    whitespace: Option<String>,
    /// A patch fits lines that differ from its own in white space only: `apply.ignoreWhitespace`, or `whitespace` as above.
    fits_loosely: bool,
}

impl PatchSettings {
    /// A value Git does not know stops Git, and so it does here.
    fn read(config: &git2::Config) -> Result<Self> {
        let value = |key: &str, known: &[&str]| match config_value::text(config, key).unsupported(OP)? {
            Some(value) if !known.contains(&value.as_str()) => Err(unsupported_error(
                OP,
                format!(
                    "the setting {key} is '{value}', which Git does not know and stops at too; nothing was changed"
                ),
            )),
            value => Ok(value),
        };
        let whitespace = value("apply.whitespace", &["warn", "nowarn", "error", "error-all", "fix", "strip"])?
            .filter(|value| !matches!(value.as_str(), "warn" | "nowarn"));
        let ignored = value("apply.ignorewhitespace", &["change", "no", "false", "never", "none"])?;
        Ok(Self { fits_loosely: whitespace.is_some() || ignored.as_deref() == Some("change"), whitespace })
    }
}

type Side = Option<(Oid, u32)>;

fn in_the_way(paths: &[&String]) -> anyhow::Error {
    let mut text = String::new();
    for path in paths {
        text.push_str(&format!("{path} already exists, no checkout\n"));
    }
    text.push_str("error: could not restore untracked files from stash");
    git_error(text, 1)
}

/// The index has files in the folder `path`.
fn below(index: &git2::Index, path: &str, ignorecase: bool) -> bool {
    index.iter().any(|entry| is_below(&entry.path, path, ignorecase))
}

/// (Only the capitals of A to Z are folded, as Git does. A folder that is there under a name with another `É` is taken for
/// an untracked one: the stash is refused then, and nothing is lost.)
fn is_below(path: &[u8], folder: &str, ignorecase: bool) -> bool {
    path.split_at_checked(folder.len()).is_some_and(|(start, rest)| {
        let same = start == folder.as_bytes() || (ignorecase && start.eq_ignore_ascii_case(folder.as_bytes()));
        same && rest.first() == Some(&b'/')
    })
}

/// A file of the branch and an untracked file of the stash of which one needs a folder where the other is a file.
struct OneName<'a> {
    /// The branch's, with its mode.
    path: &'a str,
    mode: u32,
    untracked: &'a str,
    /// It is the untracked file that needs the folder.
    in_a_folder: bool,
}

impl OneName<'_> {
    fn refusal(&self) -> anyhow::Error {
        let OneName { path, untracked, .. } = self;
        let what = if file_mode(self.mode) == git2::FileMode::Link { "link" } else { "file" };
        let why = if self.in_a_folder {
            format!("needs a folder where this branch has the {what} '{path}'")
        } else {
            format!("needs the place of the folder in which this branch has '{path}'")
        };
        unsupported_error(
            OP,
            format!(
                "the untracked file '{untracked}' of the stash {why}. Nothing was changed. Apply the stash on a branch \
                 without '{path}', or move that out of the way and commit it first"
            ),
        )
    }
}

/// The untracked files that a stash puts back, by their names and by those of the folders above them. With
/// `core.ignorecase` every way of writing a name is one.
struct Names<'a> {
    files: HashMap<Cow<'a, str>, &'a str>,
    folders: HashMap<Cow<'a, str>, &'a str>,
    /// The folders that have one of `folders` in them; the top one is "".
    parents: HashSet<Cow<'a, str>>,
    ignorecase: bool,
}

impl<'a> Names<'a> {
    fn of(restored: &'a BTreeMap<String, (Oid, u32)>, ignorecase: bool) -> Names<'a> {
        let mut names = Names { files: HashMap::new(), folders: HashMap::new(), parents: HashSet::new(), ignorecase };
        for path in restored.keys() {
            names.files.insert(names.spelled(path), path);
            for (end, _) in path.match_indices('/') {
                names.folders.entry(names.spelled(&path[..end])).or_insert(path);
                names.parents.insert(names.spelled(folder_of(&path[..end])));
            }
        }
        names
    }

    fn spelled<'n>(&self, name: &'n str) -> Cow<'n, str> {
        if self.ignorecase { worktree_writer::fold_name(name).into() } else { name.into() }
    }

    /// Whether [`Names::against`] can have an answer for a path that is in this folder itself. An index has the paths of a
    /// folder near each other: one question for each folder spares nearly all of the paths.
    fn is_about(&self, folder: &str) -> bool {
        let folder = self.spelled(folder);
        let mut above = folder.match_indices('/').map(|(end, _)| &folder[..end]).chain([&*folder]);
        self.parents.contains(&folder) || above.any(|above| self.files.contains_key(above))
    }

    /// The untracked file that cannot be on the disk together with `path` of the branch.
    fn against<'n>(&self, path: &'n str, mode: u32) -> Option<OneName<'n>>
    where
        'a: 'n,
    {
        // (a submodule is a folder)
        let folder = if mode == GITLINK { None } else { self.folders.get(&self.spelled(path)) };
        if let Some(untracked) = folder {
            return Some(OneName { path, mode, untracked, in_a_folder: true });
        }
        let untracked = path.match_indices('/').find_map(|(end, _)| self.files.get(&self.spelled(&path[..end])))?;
        Some(OneName { path, mode, untracked, in_a_folder: false })
    }
}

/// The folder in which the path is; the top one is "".
fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Refuses before the first write what cannot be on the disk together: a file of the branch, as the stash changes it, and an
/// untracked file of the stash that needs a folder there, or the other way round. Git 2.56.1 writes the first and stops then
/// ("cannot create directory", "already exists, no checkout").
///
/// `moves`: without the untracked files. `set_aside`: files that stay as they are, but whose names the untracked files need;
/// one that is gone from the disk makes room, as with Git. `stages`: of the files in conflict, and one of those that a sparse
/// checkout has left out comes to the disk.
fn refuse_one_name_for_two(
    txn: &IndexTxn,
    workdir: &Path,
    restored: &BTreeMap<String, (Oid, u32)>,
    moves: &[Change],
    set_aside: &BTreeMap<String, IndexEntry>,
    stages: &[&MergedEntry],
    border: Option<&Border>,
) -> Result<()> {
    if restored.is_empty() {
        return Ok(());
    }
    let names = Names::of(restored, txn.settings.ignorecase);
    // (in a sparse checkout only what comes to the disk)
    let written = border.map_or(moves, |border| border.changes()).iter();
    let written = written.filter(|change| !restored.contains_key(&change.path));
    let mut written = written.filter_map(|change| change.new.map(|(_, mode)| (change.path.as_str(), mode)));
    if let Some(found) = written.find_map(|(path, mode)| names.against(path, mode)) {
        return Err(found.refusal());
    }
    let stands = |found: &OneName<'_>| sparse_move::is_there(workdir, found.path);
    let comes =
        |entry: &IndexEntry| entry.flags_extended & 0x4000 != 0 && stages.iter().any(|stage| stage.path == entry.path);
    for (path, entry) in set_aside {
        if let Some(found) = names.against(path, entry.mode).filter(|found| stands(found) || comes(entry)) {
            return Err(found.refusal());
        }
    }
    if names.ignorecase {
        // (`set_aside` does not have the ones that are written in another way)
        let moved: HashSet<&str> = sparse_move::touched(moves, border).collect();
        let mut last = None;
        for entry in txn.index.views().map_err(|error| native_write::fatal(&error))?.iter() {
            let Ok(path) = std::str::from_utf8(entry.path()) else { continue };
            let folder = folder_of(path);
            let is_about = match last {
                Some((known, is_about)) if known == folder => is_about,
                _ => names.is_about(folder),
            };
            last = Some((folder, is_about));
            if !is_about || moved.contains(path) {
                continue;
            }
            if let Some(found) = names.against(path, entry.mode()).filter(stands) {
                return Err(found.refusal());
            }
        }
    }
    Ok(())
}

fn file_mode(mode: u32) -> git2::FileMode {
    match mode {
        0o100_755 => git2::FileMode::BlobExecutable,
        0o120_000 => git2::FileMode::Link,
        _ => git2::FileMode::Blob,
    }
}

/// Where the working half of a stash is in the way of its untracked files `restored`, and what belongs there instead. Git
/// makes two kinds of such stashes and cannot put either back ("already exists, no checkout"), because it writes the one
/// half and finds it in the way of the other:
///
/// - After `git rm --cached <file>` the file is still on the disk: for the comparison with HEAD it is there, and for the
///   index it is untracked. Its place gets what the base has; the two halves are the same file, or it is refused.
/// - An untracked `h/x` where the tracked file `h` was deleted, or an untracked `h` where the staged `h/x` was. Both cannot
///   have been on the disk, so Git took the one that is gone from HEAD or from the index: it is left out.
fn in_both_halves(
    repo: &Repository,
    restored: &BTreeMap<String, (Oid, u32)>,
    base: Oid,
    index: Oid,
    work: Oid,
) -> Result<BTreeMap<String, Side>> {
    let tree = |id| TreePaths::of(repo, id).map_err(|e| native_write::fatal(&e));
    let (mut base, mut index, mut work) = (tree(base)?, tree(index)?, tree(work)?);
    let entry = |tree: &mut TreePaths<'_>, path: &str| tree.get(path).map_err(|e| native_write::fatal(&e));
    let mut found = BTreeMap::new();
    let mut gone = |path: String, tracked: (Oid, u32)| -> Result<()> {
        let known = entry(&mut index, &path)? == Some(tracked) || entry(&mut base, &path)? == Some(tracked);
        if !known || tracked.1 == GITLINK {
            return Err(unsupported_error(
                OP,
                format!("the stash holds {path} and an untracked file that needs its place; nothing was changed"),
            ));
        }
        found.insert(path, None);
        Ok(())
    };
    let mut same: Vec<&String> = Vec::new();
    for (path, untracked) in restored {
        for (at, _) in path.match_indices('/') {
            match entry(&mut work, &path[..at])? {
                Some((_, 0o040_000)) => {}
                None => break,
                Some(tracked) => {
                    gone(path[..at].to_string(), tracked)?;
                    break;
                }
            }
        }
        match entry(&mut work, path)? {
            None => {}
            Some((folder, 0o040_000)) => {
                for (below, tracked) in flatten(repo, folder)? {
                    gone(format!("{path}/{below}"), tracked)?;
                }
            }
            Some(tracked) if tracked == *untracked => {
                same.push(path);
            }
            Some(_) => {
                return Err(unsupported_error(
                    OP,
                    format!(
                        "the stash holds {path} twice, tracked and untracked, and the two are not the same; nothing was \
                         changed"
                    ),
                ));
            }
        }
    }
    for path in same {
        found.insert(path.clone(), entry(&mut base, path)?);
    }
    Ok(found)
}

/// The paths whose file comes to the disk in a sparse checkout, wherever it is: conflicts, untracked files, and each file whose
/// text the index does not hold afterwards. `staged`: what the index gets back; None: the merge stopped, and what it made
/// without a conflict is staged.
///
/// Git 2.56.1 keeps to that without `--index`. With it, a file outside whose change is not staged gets neither a file nor an
/// entry, and a pop deletes the stash (`native_sparse_writes`, `what_a_stash_changes_outside_is_never_dropped`).
fn comes_to_the_disk<'a>(
    moves: &'a [Change],
    stages: &[&'a MergedEntry],
    restored: &'a BTreeMap<String, (Oid, u32)>,
    over: &'a BTreeMap<String, (IndexEntry, (Oid, u32))>,
    staged: Option<&BTreeMap<String, Option<(Oid, u32)>>>,
) -> Conflicts<'a> {
    let is_only_a_change = |change: &&Change| {
        change.new.is_some() && staged.is_some_and(|staged| staged.get(&change.path) != Some(&change.new))
    };
    let changed = moves.iter().filter(is_only_a_change).map(|change| change.path.as_bytes());
    let untracked = restored.keys().chain(over.keys()).map(|path| path.as_bytes());
    Conflicts::at(stages.iter().map(|entry| &entry.path[..]).chain(untracked).chain(changed))
}

/// A file that the stash deletes, without the deletion being staged, shows as deleted afterwards: its entry loses the mark of a
/// file that is left out. With `sparse.expectFilesOutsideOfPatterns` the mark can be there and the file too. Nobody has looked at
/// it then, and Git deletes the one outside with whatever it holds. `stay_left_out`: the ones that the person did not delete.
///
/// Not asked where the deletion ends staged (it was, or the apply stops at a conflict): the entry goes then without a look at the
/// disk, and the file stays as an untracked one.
fn refuse_unseen_deletions(
    txn: &IndexTxn,
    workdir: &Path,
    moves: &[Change],
    staged: &BTreeMap<String, Option<(Oid, u32)>>,
    stay_left_out: &BTreeSet<String>,
) -> Result<()> {
    let is_marked = |path: &str| {
        let entry = txn.index.get_path(Path::new(path), 0);
        entry.is_some_and(|entry| entry.flags_extended & 0x4000 != 0)
    };
    let mut deleted = moves.iter().filter(|change| change.new.is_none() && staged.get(&change.path) != Some(&None));
    let unseen = deleted.find(|change| {
        !stay_left_out.contains(&change.path) && is_marked(&change.path) && sparse_move::is_there(workdir, &change.path)
    });
    let Some(Change { path, .. }) = unseen else { return Ok(()) };
    Err(unsupported_error(
        OP,
        format!(
            "'{path}' is marked as left out (skip-worktree) but is there, and the stash deletes it: what is in it \
             could be lost; nothing was changed.\n\nMove the file away, or take the mark off with `git update-index \
             --no-skip-worktree`, and try again."
        ),
    ))
}

/// The working file `path` is as the index has it.
fn unchanged(txn: &IndexTxn, path: &str) -> Result<bool> {
    let mut options = git2::DiffOptions::new();
    options.disable_pathspec_match(true).pathspec(path).map_err(|e| native_write::fatal(&e))?;
    let diff =
        txn.repo.diff_index_to_workdir(Some(&txn.index), Some(&mut options)).map_err(|e| native_write::fatal(&e))?;
    Ok(diff.deltas().len() == 0)
}

/// What follows Git's refusal of a stash with a staged part while `names` are staged: Git calls them local changes and names no
/// way out. (The app shows a last line that ends so in place of Git's first.)
fn staged_beside(names: &[String]) -> String {
    let (who, them) = match names {
        [one] => (format!("{one} is"), one.as_str()),
        [one, other] => (format!("{one} and {other} are"), "them"),
        _ => (format!("{} and {} other files are", names[0], names.len() - 1), "them"),
    };
    format!(
        "{who} staged, and the stash has staged changes of its own. Nothing was changed. Unstage or commit {them}, and try \
         again."
    )
}

/// What Git's patch of one staged change (`git apply --cached`) does to an index entry.
enum Staged {
    /// It applies, and the entry is this one then.
    As(Side),
    /// It does not apply, and Git stages none of the changes ("conflicts in index").
    DoesNotApply,
    /// The entry has the change already, and the patch may find a place there once more.
    Twice,
    Uncertain,
}

/// The change from `before` to `after`, applied to the entry `now`. For Git the mode of a file is not a part of what has to
/// match: another one is a warning, a change of the mode applies to any text, and a change of the text leaves the mode.
fn staged_again(repo: &Repository, before: Side, after: Side, now: Side, settings: &PatchSettings) -> Result<Staged> {
    let file = |side: Side| side.filter(|(_, mode)| matches!(mode, 0o100_644 | 0o100_755));
    if now == before {
        return Ok(Staged::As(after));
    }
    if let (Some((old, old_mode)), Some((id, mode))) = (file(before), file(now)) {
        if after.is_none() && id == old {
            return Ok(Staged::As(None));
        }
        if let Some((new, new_mode)) = file(after) {
            if new == old {
                return Ok(Staged::As(Some((id, new_mode))));
            }
            if id == old {
                return Ok(Staged::As(Some((new, if new_mode == old_mode { mode } else { new_mode }))));
            }
            if id == new {
                let again = settings.fits_loosely || may_apply_again(repo, old, new)?;
                return Ok(if again { Staged::Twice } else { Staged::DoesNotApply });
            }
        }
    }
    // a file that is there already ("already exists in index", whatever it holds) or gone already, another link, another
    // commit of a submodule
    Ok(if now == after || before.is_none() { Staged::DoesNotApply } else { Staged::Uncertain })
}

/// The text of a side: nothing for one that is not there, or that is a submodule.
fn text_of(repo: &Repository, side: Side) -> Result<Vec<u8>> {
    match side.filter(|(_, mode)| *mode != GITLINK) {
        Some((id, _)) => Ok(repo.find_blob(id).map_err(|e| native_write::fatal(&e))?.content().to_vec()),
        None => Ok(Vec::new()),
    }
}

/// The patch between two texts with Git's three lines around a change. `heuristic` is `diff.indentHeuristic`: which of
/// several equal lines is the changed one.
fn patch_of<'a>(old: &'a [u8], new: &'a [u8], heuristic: bool) -> Result<git2::Patch<'a>> {
    let mut options = git2::DiffOptions::new();
    options.context_lines(3).indent_heuristic(heuristic).force_text(true);
    git2::Patch::from_buffers(old, None, new, None, Some(&mut options)).map_err(|e| native_write::fatal(&e))
}

/// Whether the patch from `old` to `new` may apply to `new` itself. It does not when a line it needs is nowhere in `new`, or
/// when its first hunk has no place there. Git looks for a hunk everywhere in the file; one that begins at the first line, or
/// that has no line after its change, fits only at the start or at the end.
fn may_apply_again(repo: &Repository, old: Oid, new: Oid) -> Result<bool> {
    let fatal = |e: git2::Error| native_write::fatal(&e);
    let (old, new) = (repo.find_blob(old).map_err(fatal)?, repo.find_blob(new).map_err(fatal)?);
    let lines: Vec<&[u8]> = new.content().split_inclusive(|byte| *byte == b'\n').collect();
    let known: std::collections::HashSet<&[u8]> = lines.iter().copied().collect();
    for heuristic in [true, false] {
        let patch = patch_of(old.content(), new.content(), heuristic)?;
        let mut fits = true;
        for hunk in 0..patch.num_hunks() {
            let (header, count) = patch.hunk(hunk).map_err(fatal)?;
            let start = header.old_start();
            let mut needed: Vec<Vec<u8>> = Vec::new();
            let mut after_change = 0;
            for line in 0..count {
                let line = patch.line_in_hunk(hunk, line).map_err(fatal)?;
                match line.origin() {
                    ' ' => after_change += 1,
                    '-' | '+' => after_change = 0,
                    // (the note that the line before has no line end)
                    _ => continue,
                }
                if line.origin() != '+' {
                    needed.push(line.content().to_vec());
                }
            }
            let at = |place: usize| {
                lines
                    .get(place..place + needed.len())
                    .is_some_and(|there| there.iter().zip(&needed).all(|(a, b)| *a == b.as_slice()))
            };
            let end = lines.len().checked_sub(needed.len());
            let placed = match (start <= 1, after_change == 0) {
                (true, true) => end == Some(0) && at(0),
                (true, false) => at(0),
                (false, true) => end.is_some_and(at),
                (false, false) => (0..=end.unwrap_or(0)).any(at),
            };
            // (the hunks before a later one may have moved or made its lines: there only a line that is nowhere decides)
            if needed.iter().any(|line| !known.contains(line.as_slice())) || (hunk == 0 && !placed) {
                fits = false;
                break;
            }
        }
        if fits {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a line that is added from `before` to `after` may have what Git calls a white space error. Git's rules can be set
/// (`core.whitespace`, the attribute `whitespace`), so this is wider than any of them: white space at the end of a line or
/// at its start, or an empty line added to a text that ends with one.
fn adds_whitespace(repo: &Repository, before: Side, after: Side) -> Result<bool> {
    let fatal = |e: git2::Error| native_write::fatal(&e);
    let white = |byte: &u8| byte.is_ascii_whitespace() || *byte == 0x0b;
    let blank = |line: &[u8]| line.iter().all(white);
    let (old, new) = (text_of(repo, before)?, text_of(repo, after)?);
    let ends_blank = new.split_inclusive(|byte| *byte == b'\n').next_back().is_some_and(blank);
    let patch = patch_of(&old, &new, true)?;
    for hunk in 0..patch.num_hunks() {
        for line in 0..patch.num_lines_in_hunk(hunk).map_err(fatal)? {
            let line = patch.line_in_hunk(hunk, line).map_err(fatal)?;
            if line.origin() != '+' {
                continue;
            }
            let text = line.content().strip_suffix(b"\n").unwrap_or(line.content());
            if text.first().is_some_and(white) || text.last().is_some_and(white) || (text.is_empty() && ends_blank) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// What Git does with the submodules of a move. A folder that is there is left alone, whatever commit it is at and
/// whatever it holds; a missing one is made (empty). A submodule the stash does not have loses its folder only when that
/// is empty: Git tries to remove it, warns, and goes on, so such a removal is not a move of any file and is taken out. The
/// answer has those.
fn settle_submodules(workdir: &Path, moves: &mut Vec<Change>) -> Result<BTreeSet<String>> {
    let refuse = |path: &str, why: &str| Err(unsupported_error(OP, format!("{path} {why}; nothing was changed")));
    let link = |side: Option<(Oid, u32)>| side.is_some_and(|(_, mode)| mode == GITLINK);
    let mut stays: BTreeSet<String> = BTreeSet::new();
    for change in moves.iter().filter(|change| link(change.old) || link(change.new)) {
        let path = change.path.as_str();
        if (change.old.is_some() && !link(change.old)) || (change.new.is_some() && !link(change.new)) {
            return refuse(path, "is a submodule on one side and a file or link on the other");
        }
        let folder = workdir.join(path);
        let holds_something = match std::fs::symlink_metadata(&folder) {
            Err(error) if crate::not_there::is_absent(&error) => false,
            Ok(meta) if meta.is_dir() && !is_link(&meta) => {
                std::fs::read_dir(&folder).map_or(true, |mut entries| entries.next().is_some())
            }
            _ => return refuse(path, "is a submodule, and something else than its folder is there"),
        };
        if change.new.is_none() && holds_something {
            stays.insert(change.path.clone());
        }
        if let (None, Some((id, _)), true) = (change.old, change.new, holds_something)
            && !crate::native_write::worktree_guard::names_commit(&folder, id)
        {
            return refuse(path, "is a submodule the stash adds, and its folder is there at another commit");
        }
    }
    moves.retain(|change| !stays.contains(&change.path));
    Ok(stays)
}

/// One run of [`bring::rounds`]: `git stash apply [--index]` of `stash`, under the repository's write lock. With `drop` (a pop) the entry goes after
/// the files and the index are in place.
pub(crate) fn apply(
    git: &Git,
    location: &RepositoryLocation,
    stash: &StashEntry,
    drop: bool,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<StashApplyResult> {
    cancel.check()?;
    // (what the engine cannot do is said before what is wrong with the entry)
    let repo = declined::before_any_change(native_write::open_for_write(git, location, OP))?;
    // (Git runs both for the files and ORIG_HEAD, and again for the entry of a pop, which goes last)
    HookSet::locate(git, &repo, OP)?.ensure_runnable(OP, &["reference-transaction", "post-index-change"])?;
    std::mem::drop(repo);
    // the entry is still what the caller saw
    let listed = git.stashes(location)?;
    if !listed.get(stash.index).is_some_and(|entry| entry.id.eq_ignore_ascii_case(&stash.id)) {
        return Err(git_error(crate::stash::STASH_LIST_CHANGED, 1));
    }
    apply_commit(git, location, &stash.id, true, OnConflict::Write, drop.then_some(stash), cancel, round)
}

/// What [`apply_commit`] does with a merge that conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnConflict {
    /// The markers and the stages, as Git; the result names the files.
    Write,
    /// An error by name with nothing changed: for a caller that has another place for the stash (a merge's autostash).
    Refuse,
}

/// [`apply`] of the stash commit `id`, in the list or not (a merge's autostash is not). `with_index`: bring back what was
/// staged as staged. `drop`: the entry of the list that goes once everything is in place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_commit(
    git: &Git,
    location: &RepositoryLocation,
    id: &str,
    with_index: bool,
    on_conflict: OnConflict,
    drop: Option<&StashEntry>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<StashApplyResult> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    native_write::interrupted_merge::before_write(&repo, OP)?;
    native_write::stopped_switch::refuse(git, &repo, cancel)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction", "post-index-change"])?;
    let work_id = native_write::format_of(&repo)?.parse(id).map_err(|e| native_write::fatal(&e))?;
    let work = repo.find_commit(work_id).map_err(|e| native_write::fatal(&e))?;
    let parents: Vec<Oid> = work.parent_ids().collect();
    if parents.len() < 2 || parents.len() > 3 {
        return Err(unsupported_error(OP, "the stash commit does not have the form Git makes; nothing was changed"));
    }
    let base_commit = repo.find_commit(parents[0]).map_err(|e| native_write::fatal(&e))?;
    let index_commit = repo.find_commit(parents[1]).map_err(|e| native_write::fatal(&e))?;
    let b_tree = base_commit.tree_id();
    let i_tree = index_commit.tree_id();
    let mut w_tree = work.tree_id();
    let is_only_untracked = w_tree == b_tree;
    let untracked_tree = match parents.get(2) {
        Some(id) => Some(repo.find_commit(*id).map_err(|e| native_write::fatal(&e))?.tree_id()),
        None => None,
    };
    let staged = with_index && b_tree != i_tree;

    let workdir = native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"));
    let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
    let _keeping = kept_trees::keep(&txn.repo);
    if txn.index.has_conflicts() {
        return Err(git_error("Resolve the conflicts in this checkout before applying a stash.", 1));
    }
    let is_sparse = sparse_move::is_on(&txn.repo, OP)?;
    let ignorecase = txn.settings.ignorecase;
    for entry in txn.index.iter() {
        if entry.flags & 0x8000 != 0
            || (entry.flags_extended & 0x4000 != 0 && !is_sparse)
            || entry.flags_extended & 0x2000 != 0
        {
            return Err(unsupported_error(
                OP,
                format!(
                    "{} is marked assume-unchanged, skip-worktree or intent-to-add, which is not handled here; nothing was changed",
                    String::from_utf8_lossy(&entry.path)
                ),
            ));
        }
    }
    // (what is made from here on is on the disk before the index names it)
    let batch = native_write::flush::batch(&txn.repo);
    let remembered = txn.index.tree_cache().map_err(|e| native_write::fatal(&e))?;
    let c_tree = txn.write_tree().map_err(|e| native_write::fatal(&e))?;
    mark("index written as a tree");

    // the untracked files of the stash: written first by Git, and never over a file that is there
    let mut restored: BTreeMap<String, (Oid, u32)> = BTreeMap::new();
    // those of them that are written over the clean tracked file at their place, with its index entry, and folders that
    // have to be gone by the time a file of theirs comes
    let mut over: BTreeMap<String, (IndexEntry, (Oid, u32))> = BTreeMap::new();
    let mut in_folders: Vec<String> = Vec::new();
    let mut work_id = work_id;
    // files that were left out when the stash was made, and whose folder an untracked file of it takes the place of
    let mut stay_left_out: BTreeSet<String> = BTreeSet::new();
    if let Some(tree) = untracked_tree {
        restored = flatten(&txn.repo, tree)?;
        if restored.values().any(|(_, mode)| *mode == GITLINK) {
            return Err(unsupported_error(
                OP,
                "an untracked folder of the stash holds another repository; nothing was changed",
            ));
        }
        let mut twice = in_both_halves(&txn.repo, &restored, b_tree, i_tree, w_tree)?;
        // (that a file of the base is gone is only concluded from the untracked one, and where the branch has none of that name
        // any more there is nothing to conclude: the stash says the same of it as Git's)
        let mut base = TreePaths::of(&txn.repo, b_tree).map_err(|e| native_write::fatal(&e))?;
        twice.retain(|path, before| {
            let is_new = !matches!(base.get(path), Ok(Some(_)));
            before.is_some() || is_new || checkout_guards::exact_entry(&txn.index, path).is_some()
        });
        stay_left_out.extend(twice.iter().filter(|(_, before)| before.is_none()).map(|(path, _)| path.clone()));
        if !twice.is_empty() {
            let mut update = git2::build::TreeUpdateBuilder::new();
            for (path, before) in &twice {
                match before {
                    Some((id, mode)) => update.upsert(path.as_str(), *id, file_mode(*mode)),
                    None => update.remove(path.as_str()),
                }
                .map_err(|e| native_write::fatal(&e))?;
            }
            let tree = txn.repo.find_tree(w_tree).map_err(|e| native_write::fatal(&e))?;
            w_tree = update.create_updated(&txn.repo, &tree).map_err(|e| native_write::fatal(&e))?;
            let tree = txn.repo.find_tree(w_tree).map_err(|e| native_write::fatal(&e))?;
            let (author, committer) = (work.author(), work.committer());
            work_id = txn
                .repo
                .commit(None, &author, &committer, "stash", &tree, &[&base_commit])
                .map_err(|e| native_write::fatal(&e))?;
            for path in twice.keys() {
                if !restored.contains_key(path) {
                    continue;
                }
                let there = std::fs::symlink_metadata(workdir.join(path.as_str())).is_ok();
                if there && let Some(entry) = txn.index.get_path(Path::new(path), 0) {
                    let target = restored[path];
                    // (one with a move is looked at by its proof)
                    if (entry.id, entry.mode) != target || unchanged(&txn, path)? {
                        restored.remove(path);
                        over.insert(path.clone(), (entry, target));
                    }
                }
            }
        }
        let mut present: Vec<&String> = Vec::new();
        for path in restored.keys() {
            match std::fs::symlink_metadata(workdir.join(path.as_str())) {
                Ok(meta) if meta.is_dir() && below(&txn.index, path, ignorecase) => in_folders.push(path.clone()),
                Ok(_) => present.push(path),
                Err(_) => {}
            }
        }
        if !present.is_empty() {
            if restored.len() > present.len() {
                return Err(unsupported_error(
                    OP,
                    format!(
                        "{} of the untracked files of the stash are already there and the others are not; Git would \
                         write the others, which is not done here; nothing was changed",
                        present.len()
                    ),
                ));
            }
            return Err(in_the_way(&present));
        }
    }

    mark("untracked files looked at");
    // the staged state of the stash, as `git apply --cached` of its diff would leave the index
    refuse_unreadable(&txn.repo, [b_tree, i_tree])?;
    let mut staged_paths: BTreeMap<String, Option<(Oid, u32)>> = BTreeMap::new();
    let mut index_restored = true;
    let bring_back = staged && c_tree != i_tree;
    if bring_back {
        let settings = PatchSettings::read(&repo.config().map_err(|e| native_write::fatal(&e))?)?;
        let mut uncertain: Option<String> = None;
        for change in checkout_guards::changes_of(&txn.repo, Some(b_tree), i_tree, OP)? {
            let Change { path, old: before, new: after } = change;
            let now = txn.index.get_path(Path::new(&path), 0).map(|entry| (entry.id, entry.mode));
            let why = match staged_again(&txn.repo, before, after, now, &settings)? {
                Staged::As(target) => {
                    staged_paths.insert(path.clone(), target);
                    match &settings.whitespace {
                        Some(value) if adds_whitespace(&txn.repo, before, after)? => format!(
                            "the setting apply.whitespace is {value}, and a line that is staged in {path} has white space \
                             that Git may change or refuse with it"
                        ),
                        _ => continue,
                    }
                }
                // one change that does not apply is enough: all of them come without the index then
                Staged::DoesNotApply => {
                    index_restored = false;
                    break;
                }
                Staged::Twice => format!(
                    "the staged change to {path} is in the current file already, and Git may stage it there a second time"
                ),
                Staged::Uncertain => format!(
                    "{path} is staged differently from the stash's base, and whether Git applies the staged change to it \
                     is not certain"
                ),
            };
            uncertain.get_or_insert(why);
        }
        if !index_restored {
            staged_paths.clear();
        } else if let Some(why) = uncertain {
            return Err(unsupported_error(OP, format!("{why}; nothing was changed")));
        }
    }
    // Git's merge needs the index to be what HEAD holds when the staged state is brought back: it names the files
    // that differ ("Your local changes ... overwritten by merge") and says the index was not restored
    if bring_back && index_restored {
        let head_tree = head_tree_of(&repo);
        if head_tree != Some(c_tree) {
            let from = match head_tree {
                Some(id) => Some(txn.repo.find_tree(id).map_err(|e| native_write::fatal(&e))?),
                None => None,
            };
            let to = txn.repo.find_tree(c_tree).map_err(|e| native_write::fatal(&e))?;
            let mut names: Vec<String> = checkout_guards::changes_for(&txn.repo, from.as_ref(), &to, OP)?
                .into_iter()
                .map(|change| change.path)
                .collect();
            names.sort();
            return Err(git_error(
                format!(
                    "error: Your local changes to the following files would be overwritten by merge:\n  {}\nIndex was not \
                     unstashed.\n{}",
                    names.join("\n  "),
                    staged_beside(&names)
                ),
                1,
            ));
        }
    }
    let with_staged_state = bring_back && index_restored;
    let nothing_staged = BTreeMap::new();
    step("stash-apply:checked")?;

    // the merge: the index's tree and the stash's, over the stash's base
    let head = repo.head().ok().and_then(|head| head.target());
    let signature = Signature::new("git stash", "git@stash", &Time::new(0, 0)).map_err(|e| native_write::fatal(&e))?;
    let ours = match head {
        Some(head) if repo.find_commit(head).map(|c| c.tree_id()).ok() == Some(c_tree) => head,
        _ => {
            let tree = txn.repo.find_tree(c_tree).map_err(|e| native_write::fatal(&e))?;
            let parents: Vec<git2::Commit<'_>> = head.and_then(|id| repo.find_commit(id).ok()).into_iter().collect();
            let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
            txn.repo
                .commit(None, &signature, &signature, "index", &tree, &parents)
                .map_err(|e| native_write::fatal(&e))?
        }
    };
    let computed = match merge_compute::compute_with_base(&txn.repo, parents[0], ours, work_id) {
        Ok(Ok(computed)) => computed,
        Ok(Err(refusal)) => {
            return Err(refusal.into_error(OP));
        }
        Err(error) => return Err(error),
    };
    mark("merge computed");
    let conflicting = !computed.is_clean();
    if conflicting && on_conflict == OnConflict::Refuse {
        let names: Vec<String> =
            computed.conflicts.iter().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
        return Err(unsupported_error(
            OP,
            format!(
                "the stash conflicts with the files in {}, and its conflicts are not written into the files here; \
                 nothing was changed",
                names.join(", ")
            ),
        ));
    }
    let mut conflicts: Vec<String> = Vec::new();
    let mut conflict_stages: Vec<MergedEntry> = Vec::new();
    let rerere = if conflicting { Some(merge_state::conflict_settings(&txn.repo, OP)?) } else { None };
    let merged = if conflicting {
        let labels = Labels::for_stash(b_tree == c_tree);
        let worked = worked_tree(&txn.repo, &computed, &labels, merge_state::conflict_style(&txn.repo), OP)?;
        conflicts = worked.conflicted;
        conflict_stages = worked.stages;
        conflicts.sort();
        if let Some(path) = conflicts.iter().find(|path| restored.contains_key(*path)) {
            return Err(unsupported_error(
                OP,
                format!("{path} conflicts and is an untracked file of the stash too; nothing was changed"),
            ));
        }
        worked.tree
    } else {
        computed.write_tree(&txn.repo)?
    };
    mark("merged tree written");
    batch.finish()?;
    let stages: Vec<&MergedEntry> = conflict_stages.iter().collect();
    let stage_names = stage_paths(&stages)?;
    cancel.check()?;
    // the move: from the index's tree to the merged one, and the untracked files as additions
    for tree in [c_tree, merged] {
        kept_trees::check(&txn.repo, tree).map_err(|e| native_write::fatal(&e))?;
    }
    let mut moves: Vec<Change> = checkout_guards::changes_of(&txn.repo, Some(c_tree), merged, OP)?;
    mark("trees compared");
    if let Some(refusal) = merge_compute::case_clash(&txn.repo, merged, &moves)? {
        return Err(refusal.into_error(OP));
    }
    // (a folder of tracked files that the merge removes makes room for the file; whatever else is in it, the proof finds)
    let gone: BTreeSet<&[u8]> =
        moves.iter().filter(|change| change.new.is_none()).map(|change| change.path.as_bytes()).collect();
    let stays = |folder: &str, path: &[u8]| is_below(path, folder, ignorecase) && !gone.contains(path);
    in_folders.retain(|folder| txn.index.iter().any(|entry| stays(folder, &entry.path)));
    for untracked in &in_folders {
        for entry in txn.index.iter().filter(|entry| stays(untracked, &entry.path)) {
            if let Ok(path) = std::str::from_utf8(&entry.path)
                && sparse_move::is_there(&workdir, path)
            {
                return Err(OneName { path, mode: entry.mode, untracked, in_a_folder: false }.refusal());
            }
        }
    }
    if !in_folders.is_empty() {
        return Err(in_the_way(&in_folders.iter().collect::<Vec<_>>()));
    }
    let kept_folders = settle_submodules(&workdir, &mut moves)?;
    let staged_state = match (conflicting, with_staged_state) {
        (true, _) => None,
        (false, true) => Some(&staged_paths),
        (false, false) => Some(&nothing_staged),
    };
    for (path, (entry, target)) in &over {
        if (entry.id, entry.mode) != *target {
            moves.push(Change { path: path.clone(), old: Some((entry.id, entry.mode)), new: Some(*target) });
        }
    }
    if with_staged_state && !conflicting {
        refuse_changed_under_staged(&txn, &staged_paths, &moves)?;
    }
    // An untracked file that comes back where a tracked one is missing (deleted on the disk, not staged so) takes the entry out
    // of the index: its own, that of a file at the name of one of its folders, or those of a folder at its name. They are set
    // aside here and put back below: the deletion is not staged.
    let named: BTreeSet<&str> = moves.iter().map(|change| change.path.as_str()).collect();
    let mut pushed_out = PushedOut::default();
    let mut set_aside: BTreeMap<String, IndexEntry> = BTreeMap::new();
    for path in restored.keys() {
        let own = txn.index.get_path(Path::new(path), 0);
        for entry in pushed_out.by(&txn.index, path).into_iter().chain(own) {
            let name = String::from_utf8(entry.path.clone()).map_err(|_| {
                unsupported_error(
                    OP,
                    format!("the name of {} is not UTF-8 text; nothing was changed", entry.path.escape_ascii()),
                )
            })?;
            if !named.contains(name.as_str()) {
                set_aside.insert(name, entry);
            }
        }
    }
    for path in set_aside.keys() {
        txn.index.remove(Path::new(path), 0).map_err(|e| native_write::fatal(&e))?;
    }
    let files_of_the_branch = moves.len();
    for (path, target) in &restored {
        moves.push(Change { path: path.clone(), old: None, new: Some(*target) });
    }
    if let Some(staged) = staged_state {
        refuse_unseen_deletions(&txn, &workdir, &moves, staged, &stay_left_out)?;
    }
    let mut border =
        Border::plan(&txn, &moves, &comes_to_the_disk(&moves, &stages, &restored, &over, staged_state), OP)?;
    // (a stash with nothing but untracked files is up to date for Git: no other file comes or goes, although the patterns are
    // others by now)
    if let Some(border) = border.as_mut().filter(|_| is_only_untracked) {
        border.keep_to(&moves);
    }
    let of_the_branch = &moves[..files_of_the_branch];
    refuse_one_name_for_two(&txn, &workdir, &restored, of_the_branch, &set_aside, &stages, border.as_ref())?;
    if let Some(border) = border.as_ref().filter(|_| conflicting) {
        border.refuse_conflicts_without_a_file(&txn, OP)?;
    }
    // Untracked files are not in the index. Where the stash brings nothing else, nothing in it changes, and it stays the file
    // that it is. (Each of 1,000 files was put into it and taken out again, which took a third of the time in a folder of
    // 100,000.) An index that did not remember its trees is written with them.
    let leaves_the_index = files_of_the_branch == 0
        && !conflicting
        && over.is_empty()
        && set_aside.is_empty()
        && stay_left_out.is_empty()
        && border.is_none()
        && (!with_staged_state || staged_paths.is_empty())
        && txn.index.tree_cache().is_ok_and(|now| now == remembered);
    mark("move planned");
    let opened = git.open(&workdir)?;
    let request = MoveRequest {
        git,
        location: &opened,
        operation: OP,
        wording: WORDING,
        changes: &moves,
        reading: crate::lfs::store::Reading::new(cancel),
    };
    // (it may end here with a list of large files to download, and begins again then)
    let from = bring::From { commit: work_id, reference: None, remote: bring::Remote::AsSet, stays: bring::NOTHING };
    let proof = || prove_move_across(&request, &txn.repo, &txn.index, border.as_ref());
    let proved = bring::listed(&request.reading, &from, round, proof).map_err(with_index_note);
    cancel.check()?;
    // Git resets the index first, whatever its merge says then; a decline of this engine changes nothing, the log neither
    if with_staged_state
        && !matches!(&proved, Err(error) if crate::unsupported(error).is_some() || bring::ends_with_a_list(error))
    {
        log_index_reset(git, location, &repo, head, &mut hooks, cancel)?;
    }
    let mut token = proved?;
    step("stash-apply:proved")?;
    cancel.check()?;

    // what the index held at the paths of the move, to put back where the stash only changes files
    let originals: BTreeMap<String, IndexEntry> = moves
        .iter()
        .filter(|change| change.old.is_some())
        .filter_map(|change| txn.index.get_path(Path::new(&change.path), 0).map(|entry| (change.path.clone(), entry)))
        .collect();
    step("stash-apply:files")?;
    // the racily clean entries are compared with their files before the move, by the attributes the files were written
    // with: Git refreshes the index first and takes an entry found clean there as up to date
    if !leaves_the_index && let Err(error) = native_write::staging::smudge_racy_entries(&mut txn, git, OP) {
        return Err(nothing_changed(format!("the index could not be compared with the files ({})", error.message())));
    }
    // AUTO_MERGE is written after the files, and the hook is asked before them: one that refuses stops the apply with the
    // files as they were (Git has changed them by then)
    let told = if w_tree != b_tree {
        let line = transaction_line(Format::of_id(merged), None, Some(merged), "AUTO_MERGE");
        Some(RefTransaction::new(line).announce(&mut hooks, cancel)?)
    } else {
        None
    };
    mark("files as new as the index compared");
    let cancel = &round.last_look(cancel, &mut token)?;
    let mut notices = token.notices().to_vec();
    if leaves_the_index {
        token = token.without_the_index();
    }
    let applied = match txn.move_files(token, None) {
        Ok(applied) => applied,
        Err(stopped) => {
            if stopped.changed {
                return Err(partial_error(
                    OP,
                    format!(
                        "{}. Some files of the stash are in the working folder; the index was not changed, so they \
                         read as changes of yours, and the stash is kept. Apply it again to finish.",
                        stopped.cause
                    ),
                ));
            }
            return Err(stopped.unchanged(nothing_changed(&stopped.cause)));
        }
    };
    // (the ones that were known before, of files outside a sparse checkout that stay, are no failure)
    let not_written = applied.notices.get(notices.len()..).unwrap_or_default();
    if !not_written.is_empty() {
        return Err(partial_error(
            OP,
            format!(
                "These files could not be written and were left as they are: {}. The other files of the stash are in \
                 the working folder, the index was not changed, and the stash is kept.",
                not_written.join("; ")
            ),
        ));
    }

    // Git's merge leaves the tree it merged in AUTO_MERGE (what `git diff AUTO_MERGE` reads), when it changed anything
    let written = told.map(|told| -> Result<()> {
        step("stash-apply:auto-merge").map_err(|e| {
            partial_error(
                OP,
                format!("The files of the stash are in the working folder; {e}. Apply it again to finish."),
            )
        })?;
        // (without a conflict they stay, as with Git)
        if conflicting {
            native_write::state_files::forget_labels(&location.git_directory);
        }
        let auto_merge = location.git_directory.join("AUTO_MERGE");
        let own = Some(native_write::flush::Own::PseudoReference);
        native_write::lock_file::write_whole(&auto_merge, format!("{merged}\n").as_bytes(), own).map_err(|e| {
            partial_error(
                OP,
                format!("The files of the stash are in the working folder, but AUTO_MERGE could not be written ({e})."),
            )
        })?;
        told.committed();
        Ok(())
    });
    written.transpose()?;
    mark("files moved");
    // the files the write made are up to date, as Git marks them (a converted one keeps its size)
    txn.mark_fresh(applied.written.iter().cloned());
    // the index: the files the stash only changes stay as they were, the files it adds are staged, and the staged
    // state comes back where it could
    let restored_paths: BTreeSet<&String> = restored.keys().collect();
    let saved = failpoint("stash-apply:index").map_err(|e| e.to_string()).and_then(|()| {
        if leaves_the_index {
            txn.leave_unchanged();
            return Ok(());
        }
        if let Some(border) = &border {
            border.settle(&mut txn).map_err(|e| e.message().to_string())?;
        }
        // (the entries that are kept are not looked up again: in a partial clone the text of a file outside may not be there)
        txn.without_repository(|index| {
            for change in &moves {
                let path = Path::new(&change.path);
                if conflicting && !restored_paths.contains(&change.path) && !over.contains_key(&change.path) {
                    // Git takes nothing back that the merge staged; the conflicts get their stages below
                    continue;
                }
                if with_staged_state && staged_paths.contains_key(&change.path) {
                    // the staged state sets this entry (below), and keeps the one the writer made when it is the same
                    continue;
                }
                if restored_paths.contains(&change.path) {
                    // untracked files stay untracked
                    let _ = index.remove_path(path);
                } else if let Some(original) = originals.get(&change.path) {
                    // a file the stash only changes or deletes keeps the entry it had (id and mode, as Git reads it back
                    // from the tree, without the file's stat): the change is not staged
                    let _ = index.remove_path(path);
                    let mut entry = entry_of(&change.path, original.id, original.mode);
                    // (without the mark of a file that is left out: one that the stash deletes shows as deleted, wherever it is)
                    if stay_left_out.contains(&change.path) && original.flags_extended & 0x4000 != 0 {
                        (entry.flags, entry.flags_extended) = (entry.flags | 0x4000, 0x4000);
                    }
                    index.add(&entry)?;
                } else if with_staged_state {
                    // a file the stash adds is staged only if the stash's index had it (below)
                    let _ = index.remove_path(path);
                }
                // otherwise the file is new, and the writer's entry (staged, with the file's stat) stays
            }
            Ok(())
        })
        .map_err(|e| e.message().to_string())?;
        // (as they were, with the mark of a file that is left out)
        txn.without_repository(|index| set_aside.values().try_for_each(|entry| index.add(entry)))
            .map_err(|e| e.message().to_string())?;
        if conflicting {
            for path in &kept_folders {
                let _ = txn.index.remove_path(Path::new(path));
            }
            txn.without_repository(|index| set_stages(index, &stages, &stage_names))
                .map_err(|e| e.message().to_string())?;
        } else if with_staged_state {
            for (path, target) in &staged_paths {
                // an entry that already is the staged one (the file was just written with that content) keeps its stat
                let now = txn.index.get_path(Path::new(path), 0).map(|entry| (entry.id, entry.mode));
                if now == *target {
                    continue;
                }
                let _ = txn.index.remove_path(Path::new(path));
                if let Some((id, mode)) = target {
                    txn.index.add(&entry_of(path, *id, *mode)).map_err(|e| e.message().to_string())?;
                }
            }
        }
        if border.is_some() {
            let new = moves.iter().filter(|change| change.old.is_none()).map(|change| change.path.as_str());
            sparse_move::show_what_is_there(&mut txn, new).map_err(|e| e.message().to_string())?;
            // (above a file that is staged again and stays left out, Git removes the empty folders)
            let is_left_out = |path: &&str| {
                let entry = txn.index.get_path(Path::new(path), 0);
                entry.is_some_and(|entry| entry.flags_extended & 0x4000 != 0)
            };
            let staged_again = staged_paths.keys().filter(|_| with_staged_state).map(String::as_str);
            sparse_move::remove_empty_folders(&workdir, staged_again.filter(is_left_out), &[]);
        }
        if !conflicting {
            mark("entries put back");
            // (nothing is staged by most of them, and then it is that tree)
            txn.write_tree_known_as(c_tree).map_err(|e| e.message().to_string())?;
        }
        txn.commit_if_changed().map(|_| ()).map_err(|e| e.message().to_string())
    });
    if let Err(cause) = saved {
        return Err(partial_error(
            OP,
            format!(
                "The files of the stash are in the working folder, but the index could not be saved ({cause}). They \
                 read as changes of yours; the stash is kept. Apply it again, or stage them yourself."
            ),
        ));
    }
    // (once, as the index is written once; Git writes it several times on the way)
    index_changed(&mut hooks, true);
    worktree_writer::forget_record(location.git_directory.as_path());
    notices.extend(request.reading.of_the_download());
    if let Some(rerere) = rerere {
        notices.extend(rerere.is_left_out(&repo, &conflicts));
        return Ok(StashApplyResult { index_restored: !staged, conflicts, dropped: false, notices });
    }
    // (the person did not ask for these files to come, and a later switch does not take them away while they are changed)
    let is_change = |path: &&String| !restored.contains_key(*path) && !over.contains_key(*path);
    notices.extend(border.iter().flat_map(|border| border.brought()).filter(is_change).map(|path| {
        format!(
            "'{path}' is outside the sparse checkout and was written all the same, because its change is not staged"
        )
    }));
    // everything is in place: a failure to take the entry out of the list is not "nothing was changed"
    let dropped = if let Some(stash) = drop {
        match git
            .open(&workdir)
            .and_then(|current| crate::ref_store::stash_log::drop_entry(git, &current, stash.index, &stash.id, cancel))
        {
            Ok(dropped) => dropped,
            Err(error) => {
                return Err(partial_error(
                    OP,
                    format!(
                        "The stash was applied (the files and the index are in place), and it was kept because it \
                         could not be deleted ({}). Delete it from the list yourself.",
                        match error.downcast_ref::<native_write::LockHeld>() {
                            Some(held) => format!("{} exists", held.lock),
                            None => format!("{error:#}").trim().trim_start_matches("fatal: ").replace('\n', " "),
                        }
                    ),
                ));
            }
        }
    } else {
        false
    };
    Ok(StashApplyResult { index_restored: index_restored || !staged, conflicts: Vec::new(), dropped, notices })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder is passed over only if no path in it is against the names of the stash: looked at with every pair of paths
    /// of up to three of these parts.
    #[test]
    fn a_folder_with_a_path_against_the_names_of_a_stash_is_never_passed_over() {
        let parts = ["f", "F", "g", "ß", "SS", "é", "É"];
        let longer = |paths: &[String]| -> Vec<String> {
            paths.iter().flat_map(|path| parts.map(|part| format!("{path}/{part}"))).collect()
        };
        let one = parts.map(String::from).to_vec();
        let two = longer(&one);
        let paths = [one, longer(&two), two].concat();
        let file = (Oid::hash_object(ObjectType::Blob, b"").unwrap(), 0o100_644);
        for ignorecase in [false, true] {
            let (mut against, mut passed_over) = (0, 0);
            for untracked in &paths {
                let restored = BTreeMap::from([(untracked.clone(), file)]);
                let names = Names::of(&restored, ignorecase);
                for path in &paths {
                    let (is_about, found) = (names.is_about(folder_of(path)), names.against(path, 0o100_644));
                    assert!(is_about || found.is_none(), "{untracked} and {path}, ignorecase {ignorecase}");
                    against += usize::from(found.is_some());
                    passed_over += usize::from(!is_about);
                }
            }
            // (how many there are follows from the parts: a path has its beginnings against it, and is against its own)
            let same = |a: &str, b: &str| {
                if ignorecase { worktree_writer::fold_name(a) == worktree_writer::fold_name(b) } else { a == b }
            };
            let begins = |a: &String, b: &String| b.match_indices('/').any(|(end, _)| same(a, &b[..end]));
            let pairs = paths.iter().flat_map(|a| paths.iter().map(move |b| (a, b)));
            assert_eq!(against, pairs.filter(|(a, b)| begins(a, b) || begins(b, a)).count());
            assert!(passed_over > paths.len() * paths.len() / 2, "{passed_over} of {}", paths.len() * paths.len());
        }
    }
}
