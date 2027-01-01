//! `git stash push [--include-untracked] [--message <m>]` without a Git program.
//!
//! What Git does: the changes of the tracked files, staged and not, become a commit `W` whose
//! tree is the working files as `git add -u` would record them, with the parents HEAD, an *index commit* `I` (the
//! index as it was) and, with `--include-untracked`, an *untracked-files commit* `U` (a root commit of the untracked,
//! not ignored files). `refs/stash` moves to `W` with a reflog line whose message is the stash message. Then
//! the untracked files go (`git clean -d`) and the checkout is reset to HEAD (`git reset --hard`).
//!
//! Here the files are never removed or rewritten by this module. The reset is a *move* from `W` to HEAD, and the
//! untracked files are removals of paths that the index (the locked copy) holds as `U` has them. That is exactly what
//! the proof of a move needs ([`prove_move_across`](crate::native_write::worktree_guard::prove_move_across)): every path the move
//! changes must hold, on the disk, what the index says, and now the index says what the stash commits will hold. So a
//! file is only ever overwritten or removed when the stash has its exact content, and the writer
//! ([`apply`](crate::native_write::worktree_writer::apply)) looks at each file once more before it writes.
//!
//! The order, and what each stop leaves:
//! 1. Everything that can refuse, and the proof of the move: nothing is changed.
//! 2. The stash objects, then `refs/stash` and its reflog. A stop here leaves unreachable objects, or the stash
//!    without any file having been touched (the next push makes a second stash, as with Git).
//! 3. The files. A stop before a file changed takes the stash entry back. A stop after it keeps the stash (its
//!    commits hold what was reverted) and says so.
//! 4. The index is saved (HEAD's entries). A stop here keeps the stash and says that the index was not saved.
//! 5. What the last stop left in the Git folder goes (`AUTO_MERGE`, `SQUASH_MSG` and others), as with `reset --hard`.
//!
//! **A submodule's folder is never looked into or changed**, and what is new in it (commits, edited or untracked files)
//! is not in the stash, as with Git. A submodule whose commit is *staged* is: the index goes back to HEAD's commit. Git
//! does not take a submodule's changes alone for something to save.
//!
//! Refused by name, before anything changes: no commit yet (Git says so as well), a conflicted index, a submodule that
//! was added or removed or whose folder is gone, files that name another filter than Git LFS's, an assume-unchanged
//! file, a skip-worktree file without a sparse checkout, names that are not text,
//! and a status that could not be read exactly.
//!
//! In a sparse checkout the way back to HEAD ends as the patterns say ([`Border`]): files outside go, those inside that
//! were left out come. What is edited outside is in the stash like anything else.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose};
use crate::errors::{Decline, git_error, unsupported_error};
use crate::model::{RepositoryLocation, StashPushResult};
use crate::native_ignore::IgnoreSetup;
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::hooks::HookSet;
use crate::native_write::identity::{self, Ident, Role};
use crate::native_write::index_txn::{IndexTxn, PushedOut};
use crate::native_write::path_rules::{self, Protect, System};
use crate::native_write::refs::HeadState;
use crate::native_write::sparse_move::{self, Border, Conflicts};
use crate::native_write::staging::{StashRules, Storing};
use crate::native_write::tree_paths::TreePaths;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move_across};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use crate::progress::Progress;
use crate::ref_store::log_identity;
pub(crate) use crate::ref_store::record_reset_to_head;
use anyhow::Result;
use git2::{IndexEntry, IndexTime, Oid, Repository};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const OP: &str = "create a stash";
const GITLINK: u32 = 0o160000;
const WORDING: Wording = Wording {
    verb: "stash",
    keep_advice: "",
    move_advice: "",
    spelling_advice: "Rename it on the disk to the repository's name, or commit it, and try again",
    during: "the stash was being made",
    ..Wording::SWITCH
};

/// `git stash` adds its own line after the sentence of a conversion that would not round-trip (`core.safecrlf=true`).
fn with_note(error: anyhow::Error, note: &str) -> anyhow::Error {
    match error.downcast_ref::<crate::GitError>() {
        Some(git) if git.message.starts_with("fatal: ") && git.message.contains(" would be replaced by ") => {
            git_error(format!("{}\n{note}", git.message), git.exit_code)
        }
        _ => error,
    }
}

fn nothing_changed(cause: impl std::fmt::Display) -> anyhow::Error {
    git_error(format!("fatal: {cause}; nothing was changed"), 128)
}

/// The first of `absent` that is a file where one of `staged` needs a folder, or the other way round, by its place, with that
/// staged one when only capitals make the difference. One pass over `staged`: an index has the paths of a folder near each
/// other, and one question for each folder spares nearly all of them.
fn first_opposite(absent: &[&str], staged: &[Vec<u8>], fold: bool) -> Option<(usize, Option<Vec<u8>>)> {
    let exact = Opposites::of(absent, false).first_in(staged);
    // (one that is the same letter by letter is in the answer without capitals, too)
    let folded = if fold { Opposites::of(absent, true).first_in(staged) } else { None };
    match (exact, folded) {
        (Some((at, _)), Some((folded, _))) if at <= folded => Some((at, None)),
        (_, Some((at, other))) => Some((at, Some(other.to_vec()))),
        (exact, None) => exact.map(|(at, _)| (at, None)),
    }
}

/// Paths by the names that a staged path must not have, each with the place of the first path that says so.
struct Opposites {
    /// The paths themselves: none of them can be a folder.
    files: HashMap<Vec<u8>, usize>,
    /// The folders above them: none of them can be a file.
    folders: HashMap<Vec<u8>, usize>,
    /// The folders that have one of `folders` in them; the top one is empty.
    parents: HashSet<Vec<u8>>,
    fold: bool,
}

impl Opposites {
    fn of(absent: &[&str], fold: bool) -> Opposites {
        let (files, folders, parents) = (HashMap::new(), HashMap::new(), HashSet::new());
        let mut found = Opposites { files, folders, parents, fold };
        for (at, path) in absent.iter().enumerate() {
            let path = found.spelled(path.as_bytes()).into_owned();
            for folder in folders_above(&path) {
                found.folders.entry(folder.to_vec()).or_insert(at);
                found.parents.insert(folder_of(folder).to_vec());
            }
            found.files.entry(path).or_insert(at);
        }
        found
    }

    fn spelled<'n>(&self, name: &'n [u8]) -> Cow<'n, [u8]> {
        if self.fold { name.to_ascii_lowercase().into() } else { name.into() }
    }

    /// Whether one of the paths is a file where `path` needs a folder, or the other way round.
    fn has(&self, path: &[u8]) -> bool {
        let path = self.spelled(path);
        self.folders.contains_key(&*path) || folders_above(&path).any(|folder| self.files.contains_key(folder))
    }

    /// The place of the first path that has one of `staged` against it, with the first of those.
    fn first_in<'s>(&self, staged: &'s [Vec<u8>]) -> Option<(usize, &'s [u8])> {
        let mut first: Option<(usize, &[u8])> = None;
        // the folder of the last path, with the answer for the folders above and whether a name in it can be one of `folders`
        let mut last: Option<(&[u8], Option<usize>, bool)> = None;
        for path in staged {
            let folder = folder_of(path);
            let (above, may_be) = match last {
                Some((known, above, may_be)) if known == folder => (above, may_be),
                _ => {
                    let spelled = self.spelled(folder);
                    let above =
                        folders_above(&spelled).chain([&*spelled]).filter_map(|name| self.files.get(name)).min();
                    (above.copied(), self.parents.contains(&*spelled))
                }
            };
            last = Some((folder, above, may_be));
            let below = if may_be { self.folders.get(&*self.spelled(path)).copied() } else { None };
            if let Some(at) = above.into_iter().chain(below).min()
                && first.is_none_or(|(known, _)| at < known)
            {
                first = Some((at, path));
            }
        }
        first
    }
}

/// The folder in which the path is; the top one is empty.
fn folder_of(path: &[u8]) -> &[u8] {
    path.iter().rposition(|byte| *byte == b'/').map_or(b"", |end| &path[..end])
}

/// Every folder above the path, the highest first.
fn folders_above(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter().enumerate().filter(|(_, byte)| **byte == b'/').map(|(end, _)| &path[..end])
}

/// Git saves the working files into a copy of the index with `update-index --add`, which never replaces a file by a
/// folder or a folder by a file: a path of HEAD that is on the disk again while the index holds such an opposite stops
/// the stash with nothing changed, in Git's words. Where capitals do not count, an opposite in other capitals is the
/// same place on the disk; Git makes a stash there that cannot be checked out, and it is refused too.
fn refuse_file_and_folder(txn: &IndexTxn, changed: &[&str]) -> Result<()> {
    let absent: Vec<&str> =
        changed.iter().copied().filter(|path| txn.index.get_path(Path::new(path), 0).is_none()).collect();
    if absent.is_empty() {
        return Ok(());
    }
    let config = txn.repo.config().map_err(|e| native_write::fatal(&e))?;
    let fold = config_value::flag(&config, "core.ignorecase").unsupported(OP)?.unwrap_or(false);
    let staged: Vec<Vec<u8>> = txn.index.iter().map(|entry| entry.path).collect();
    let Some((at, other)) = first_opposite(&absent, &staged, fold) else { return Ok(()) };
    let path = absent[at];
    let Some(other) = other else {
        return Err(git_error(
            format!(
                "error: '{path}' appears as both a file and as a directory\n\
                 error: {path}: cannot add to the index - missing --add option?\n\
                 fatal: Unable to process path {path}\n\
                 Cannot save the current worktree state"
            ),
            1,
        ));
    };
    let other = String::from_utf8(other).unwrap_or_else(|other| other.as_bytes().escape_ascii().to_string());
    Err(unsupported_error(
        OP,
        format!(
            "{path} is on the disk and {other} is staged, and one is a file where the other needs a folder \
             (capitals do not count in this repository); nothing was changed"
        ),
    ))
}

/// Refuses names of HEAD's tree that no switch would write, before anything is looked at by them. (The proof of the move at the
/// end asks the same, and by the kind of a file, too.)
fn refuse_invalid_names<'a>(repo: &Repository, mut names: impl Iterator<Item = &'a str>) -> Result<()> {
    let system = System::here();
    let config = crate::config_value::as_they_are(repo).map_err(|e| native_write::fatal(&e))?;
    let protect = Protect::from_config(&config, system);
    let found = names.find_map(|name| Some((name, path_rules::refuse_path_with(name, 0o100_644, system, protect)?)));
    let Some((name, why)) = found else { return Ok(()) };
    let name = name.escape_debug();
    Err(unsupported_error(
        OP,
        format!("the last commit has a file with an invalid name, '{name}' ({why}); nothing was changed"),
    ))
}

/// A named step: an injected failure (or death) before anything changed is a failure that changed nothing.
fn step(name: &str) -> Result<()> {
    failpoint(name).map_err(nothing_changed)
}

/// The commit message line Git builds: "<branch>: <abbreviated HEAD> <subject>" (the subject is the first paragraph of
/// HEAD's message, in one line).
pub(crate) fn subject_of(message: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for line in message.lines() {
        // Git trims the end of each line only (the start keeps its spaces), and a line of white space is blank
        let line = line.trim_end();
        if line.trim_start().is_empty() {
            if parts.is_empty() {
                continue;
            }
            break;
        }
        parts.push(line);
    }
    parts.join(" ")
}

/// Git's identity for a stash: as for a commit, and where nothing gives a name or an address, `git stash` and `git@stash`
/// (Git does not guess from the account here, and does not stop). An empty one stops it, as it does in Git for a name.
pub(crate) fn stash_ident(git: &Git, config: &git2::Config, role: Role) -> Result<Ident> {
    let (name, email) = identity::parts(git, config, role)?;
    Ok(Ident { name: name.unwrap_or_else(|| "git stash".into()), email: email.unwrap_or_else(|| "git@stash".into()) })
}

/// The index entry for a path of a tree that `Index::add` takes: the id and mode, no stat.
pub(crate) fn entry_of(path: &str, id: Oid, mode: u32) -> IndexEntry {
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

/// `git stash push`, under the repository's write lock. `message` is the caller's, already trimmed.
pub(crate) fn push(
    git: &Git,
    location: &RepositoryLocation,
    message: Option<&str>,
    include_untracked: bool,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<StashPushResult> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    native_write::interrupted_merge::before_write(&repo, OP)?;
    native_write::stopped_switch::refuse(git, &repo, cancel)?;
    let head = HeadState::read_to_write(&repo)?;
    let Some(head_id) = head.commit() else {
        return Err(git_error("You do not have the initial commit yet", 1));
    };
    let head_commit = repo.find_commit(head_id).map_err(|e| native_write::fatal(&e))?;
    let head_tree = head_commit.tree_id();

    let repo_config_flag =
        crate::config_value::as_they_are(&repo).ok().and_then(|c| c.get_string("core.logallrefupdates").ok());
    // what there is to save, as the status says it (a status that is not exact is refused, never guessed)
    let status = git.status(location)?;
    if let Some(reason) = &status.refused {
        return Err(unsupported_error(OP, format!("the status could not be read ({reason}); nothing was changed")));
    }
    // (files outside a sparse checkout that are there again are compared below, once the lock has taken their mark off)
    let (outside, unread): (Vec<_>, Vec<_>) =
        status.unread.iter().partition(|file| file.reason == crate::native::OUTSIDE_AND_THERE);
    let outside: Vec<&str> = outside.into_iter().map(|file| file.path.as_str()).collect();
    if let Some(first) = unread.first() {
        let folded = first.path.to_lowercase();
        if let Some(other) = unread.iter().skip(1).find(|other| other.path.to_lowercase() == folded) {
            let (one, two) = if first.path < other.path { (first, other) } else { (other, first) };
            return Err(unsupported_error(
                OP,
                format!(
                    "the names '{}' and '{}' differ only in capitals, and this repository is set to ignore capitals \
                     (core.ignorecase), so it is not certain which of the two a change belongs to. Nothing was changed. \
                     You can commit your changes instead, or give one of the two files another name",
                    one.path, two.path
                ),
            ));
        }
        return Err(unsupported_error(
            OP,
            format!(
                "{} could not be read ({}), so what to save is not known; nothing was changed",
                first.path, first.reason
            ),
        ));
    }
    if status.changes.iter().any(|c| c.is_unmerged) {
        return Err(git_error("error: could not write index; resolve the conflicts first (needs merge)", 1));
    }
    // Git leaves submodules out when it asks whether there is anything to save, and the stash takes only their staged
    // commits (in the index's tree). What is new inside them is not looked at
    for change in status.changes.iter().filter(|c| c.is_submodule) {
        let known = |code: char| matches!(code, '.' | ' ' | 'M');
        if !known(change.index_code) || !known(change.worktree_code) {
            return Err(unsupported_error(
                OP,
                format!(
                    "the submodule {} was added or removed, or its folder is gone, which this engine does not put in a \
                     stash yet; nothing was changed",
                    change.path
                ),
            ));
        }
    }
    let tracked: Vec<&crate::model::Change> =
        status.changes.iter().filter(|c| !c.is_untracked && !c.is_submodule).collect();
    // (names that only HEAD has)
    let of_head = tracked.iter().filter(|c| c.index_code == 'D').map(|c| c.path.as_str());
    let of_head = of_head.chain(tracked.iter().filter_map(|c| c.old_path.as_deref()));
    refuse_invalid_names(&repo, of_head)?;
    // (a folder that holds another repository is one path that ends in a slash: it stays, and the rest is stashed)
    let (left, mut untracked): (Vec<&str>, Vec<&str>) = if include_untracked {
        status.changes.iter().filter(|c| c.is_untracked).map(|c| c.path.as_str()).partition(|path| path.ends_with('/'))
    } else {
        Default::default()
    };
    let left: Vec<String> = left.into_iter().map(str::to_string).collect();
    // (the same with one whose `.git` is no repository, though Git stashes the files in it: what the person has there may
    // be the last copy of a submodule or a worktree that was moved)
    let workdir = native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"));
    let with_a_git = folders_with_a_git(&repo, &workdir, &untracked)?;
    untracked.retain(|path| !with_a_git.iter().any(|folder| path.starts_with(folder)));
    // (Git makes a stash without files when a repository is all there is)
    let is_nothing_listed = tracked.is_empty() && untracked.is_empty() && left.is_empty();
    if is_nothing_listed && outside.is_empty() {
        return Ok(StashPushResult { created: false, id: None, left, with_a_git });
    }

    // the names of the commits
    let config = repo.config().map_err(|e| native_write::fatal(&e))?;
    let (abbreviation, doubling) =
        git.engine().abbreviations.cached_with_doubling(&location.common_directory, Format::of_id(head_id));
    let mut abbreviation =
        abbreviation.map_err(|d| unsupported_error(OP, format!("{}; nothing was changed", d.reason())))?;
    // `core.abbrev` names the shortest length; without it (or with `auto`) the length follows the number of objects
    let asked = crate::native_patch::abbrev_setting(&config, Format::of_id(head_id))
        .map_err(|d| unsupported_error(OP, format!("{}; nothing was changed", d.reason())))?;
    match asked {
        Some(length) => abbreviation.0 = length,
        None if doubling => {
            return Err(unsupported_error(
                OP,
                "the length of an abbreviation depends on how Git counts a multi-pack index; nothing was changed",
            ));
        }
        None => {}
    }
    let short = crate::patchformat::abbreviate(&location.common_directory, &abbreviation.1, head_id, abbreviation.0)
        .ok_or_else(|| {
            unsupported_error(OP, "the abbreviation of HEAD could not be worked out; nothing was changed")
        })?;
    abbreviation.0 = short.len();
    let branch = match &head {
        HeadState::Branch { name, .. } => name.clone(),
        HeadState::Detached(_) => "(no branch)".to_string(),
    };
    let head_message =
        head_commit.message().map_err(|_| unsupported_error(OP, "HEAD's message is not text; nothing was changed"))?;
    let place = format!("{branch}: {short} {}", subject_of(head_message));
    let stash_message = match message {
        Some(text) => format!("On {branch}: {text}"),
        None => format!("WIP on {place}"),
    };
    let author = identity::signature(git, Role::Author, &stash_ident(git, &config, Role::Author)?)?;
    let committer = identity::signature(git, Role::Committer, &stash_ident(git, &config, Role::Committer)?)?;
    drop(config);
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction", "post-index-change"])?;
    if crate::ref_store::has_tables(&location.common_directory) {
        return Err(unsupported_error(OP, "the repository uses the reftable format; nothing was changed"));
    }
    cancel.check()?;

    // the index lock, and in it the working files as the stash will hold them
    drop(head_commit);
    let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
    if txn.index.has_conflicts() {
        return Err(git_error("error: could not write index; resolve the conflicts first (needs merge)", 1));
    }
    // (in a sparse checkout the mark is what leaves a file out, and the transaction has taken it off those that are there)
    let is_sparse = sparse_move::is_on(&txn.repo, OP)?;
    for entry in txn.index.iter() {
        // assume-unchanged and skip-worktree files are not looked at by Git, so what it would save is not what the
        // working folder holds
        if entry.flags & 0x8000 != 0
            || (entry.flags_extended & 0x4000 != 0 && !is_sparse)
            || entry.flags_extended & 0x2000 != 0
        {
            return Err(unsupported_error(
                OP,
                format!(
                    "{} is marked assume-unchanged, skip-worktree or intent-to-add, which Git treats in its own way; nothing was changed",
                    String::from_utf8_lossy(&entry.path)
                ),
            ));
        }
    }
    // To save such a file as a new one and then to remove it would remove the tracked file.
    match crate::same_names::tracked_otherwise(&txn.repo, &workdir, &untracked, &txn.index).as_deref() {
        Ok([]) => {}
        Ok([(new, known), ..]) => {
            return Err(unsupported_error(
                OP,
                format!(
                    "'{new}' is listed as a new file, and on this disk it is the tracked file '{known}' under another \
                     spelling. Nothing was changed. Rename the file on the disk to '{known}' and try again. A stash \
                     without the new files works if '{known}' has no changes"
                ),
            ));
        }
        Err(path) => {
            return Err(unsupported_error(
                OP,
                format!(
                    "the disk does not say whether '{path}' is a tracked file under another spelling. Nothing was changed. \
                     A stash without the new files works"
                ),
            ));
        }
    }
    // Everything the stash holds is flushed once, before its reference names it. (The app asks nobody anything meanwhile.)
    let batch = native_write::flush::batch(&txn.repo);
    let index_tree = txn.write_tree().map_err(|e| native_write::fatal(&e))?;
    let outside = changed_among(&txn, &outside)?;
    if is_nothing_listed && outside.is_empty() && index_tree == head_tree {
        return Ok(StashPushResult { created: false, id: None, left, with_a_git });
    }
    // what Git's `diff-index HEAD` names: the paths where HEAD and the working folder differ. A path taken out of the
    // index (`git rm --cached`) and still on the disk is one of them, and its bytes go into the stash. A path that is
    // in the index but not in HEAD and is gone from the disk is not (HEAD and the folder agree), so the stash keeps it
    // at its staged content.
    let on_disk = |path: &str| std::fs::symlink_metadata(workdir.join(path)).is_ok_and(|meta| !meta.is_dir());
    // (a folder of HEAD with the name of a file is not that file)
    let of_head: std::collections::HashSet<&str> = {
        let mut tree = TreePaths::of(&txn.repo, head_tree).map_err(|e| native_write::fatal(&e))?;
        let missing = tracked.iter().filter(|c| c.worktree_code == 'D').map(|c| c.path.as_str());
        let is_file = |path: &&str| matches!(tree.get(path), Ok(Some((_, mode))) if mode != 0o040_000);
        missing.chain(untracked.iter().copied()).filter(is_file).collect()
    };
    // (of a staged move the status names the new path; the old one is a path of HEAD like a removed one)
    let moved_from = tracked.iter().filter(|c| c.index_code == 'R').filter_map(|c| c.old_path.as_deref());
    let mut changed: Vec<&str> = tracked
        .iter()
        .filter(|c| {
            (c.worktree_code != '.' && c.worktree_code != ' ' && c.worktree_code != 'D')
                || (c.index_code == 'D' && c.worktree_code == '.' && on_disk(&c.path))
        })
        .map(|c| c.path.as_str())
        .chain(moved_from.filter(|path| on_disk(path)))
        .chain(outside.iter().map(String::as_str))
        .collect();
    changed.sort_unstable();
    changed.dedup();
    let gone = tracked.iter().filter(|c| c.worktree_code == 'D').map(|c| c.path.as_str());
    let gone: Vec<&str> = gone.filter(|path| *path == ".gitattributes" || path.ends_with("/.gitattributes")).collect();
    let reading = crate::lfs::store::Reading::new(cancel);
    let new: &[&str] = if include_untracked { &untracked } else { &[] };
    let storing = Storing { takes_extended: false, ..Storing::new(&reading, progress) };
    // Git saves the untracked files first, so a refusal that both kinds meet is the untracked file's
    if include_untracked {
        txn.check_paths(git, OP, new, StashRules::None, cancel)
            .map_err(|e| with_note(e, "Cannot save the untracked files"))?;
    }
    refuse_file_and_folder(&txn, &changed)?;
    // Git refreshes the index first, while the files and the attributes are still the ones that go into the stash: see
    // `native_write::refresh`. The changed files are staged or removed below.
    let replaced = tracked.iter().map(|change| change.path.as_str()).chain(outside.iter().map(String::as_str));
    native_write::refresh::refresh_index(&mut txn, git, OP, replaced)
        .map_err(|e| nothing_changed(format!("the index could not be compared with the files ({})", e.message())))?;
    txn.stage_paths_with(git, OP, &changed, StashRules::IndexWithout(&gone), &storing, cancel)
        .map_err(|e| with_note(e, "Cannot save the current worktree state"))?;
    let mut kept_missing: Vec<String> = Vec::new();
    for change in tracked.iter().filter(|c| c.worktree_code == 'D') {
        if of_head.contains(change.path.as_str()) {
            txn.stage_delete(&change.path).map_err(|e| native_write::fatal(&e))?;
        } else {
            kept_missing.push(change.path.clone());
        }
    }
    // A staged file that is gone from the disk, where an untracked file now needs its name for a folder (or the other
    // way round): Git puts both into the stash, and then neither Git nor anybody else can put that stash back. The
    // staged file is in the commit of the index, so the commit of the working files leaves it out, as the disk does.
    let of_untracked = Opposites::of(if kept_missing.is_empty() { &[] } else { &untracked }, false);
    for path in kept_missing.iter().filter(|path| of_untracked.has(path.as_bytes())) {
        txn.stage_delete(path).map_err(|e| native_write::fatal(&e))?;
    }
    let work_tree = txn.write_tree().map_err(|e| native_write::fatal(&e))?;
    // the untracked files: staged into the same copy, so that the proof sees them as tracked, and then taken out of
    // the tree of the stash itself (they are in `U`)
    let mut taken: Vec<Change> = Vec::new();
    let mut untracked_tree: Option<Oid> = None;
    // entries of files that are left out, below the name of an untracked file or link (which has their folder's place)
    let mut set_aside: Vec<IndexEntry> = Vec::new();
    let left_out = |entry: &IndexEntry| entry.flags_extended & 0x4000 != 0;
    // with --include-untracked the commit of the untracked files is made even when there are none (an empty tree)
    if include_untracked {
        if is_sparse {
            let mut pushed_out = PushedOut::default();
            set_aside = untracked.iter().flat_map(|path| pushed_out.by(&txn.index, path)).filter(left_out).collect();
        }
        txn.stage_paths_with(git, OP, new, StashRules::None, &storing, cancel)
            .map_err(|e| with_note(e, "Cannot save the untracked files"))?;
        let mut only = Format::of_id(head_id).new_index().map_err(|e| native_write::fatal(&e))?;
        for path in &untracked {
            let Some(entry) = txn.index.get_path(Path::new(path), 0) else {
                return Err(nothing_changed(format!("{path} could not be read")));
            };
            // a path HEAD has is put back by the reset (and the untracked-file clean finds nothing to remove)
            if !of_head.contains(path) {
                taken.push(Change { path: (*path).to_string(), old: Some((entry.id, entry.mode)), new: None });
            }
            only.add(&entry_of(path, entry.id, entry.mode)).map_err(|e| native_write::fatal(&e))?;
        }
        untracked_tree = Some(only.write_tree_to(&txn.repo).map_err(|e| native_write::fatal(&e))?);
    }

    let has_large = storing.is_used.get();

    // the move that follows the stash, and the proof of it before anything is written
    let work_tree_object = txn.repo.find_tree(work_tree).map_err(|e| native_write::fatal(&e))?;
    let head_tree_in_txn = txn.repo.find_tree(head_tree).map_err(|e| native_write::fatal(&e))?;
    let mut moves: Vec<Change> = checkout_guards::changes(&txn.repo, Some(&work_tree_object), &head_tree_in_txn)?;
    moves.extend(taken);
    // a path that is in the stash but gone from the disk has nothing to remove there; the index loses it afterwards
    moves.retain(|change| !kept_missing.contains(&change.path));
    drop((work_tree_object, head_tree_in_txn));
    // (nor is it in the way of a folder or a file of HEAD: it is in the stash, and HEAD's index does not have it)
    for path in &kept_missing {
        txn.stage_delete(path).map_err(|e| native_write::fatal(&e))?;
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = moves.iter().find(|change| !seen.insert(change.path.as_str())) {
        return Err(unsupported_error(
            OP,
            format!("{} would be changed twice by the same stash; nothing was changed", twice.path),
        ));
    }
    let request = MoveRequest { git, location, operation: OP, wording: WORDING, changes: &moves, reading };
    let border = Border::plan(&txn, &moves, &Conflicts::nothing_is_merged(), OP)?;
    // Git writes HEAD's version over such a file, and what the person did there is not in the stash
    if let Some(path) = border.as_ref().and_then(|border| border.there_already().first()) {
        return Err(unsupported_error(
            OP,
            format!(
                "'{path}' is marked as left out (skip-worktree) but is there, so the stash would miss its changes; nothing \
                 was changed.\n\nTake the mark off with `git update-index --no-skip-worktree` and try again."
            ),
        ));
    }
    let token = prove_move_across(&request, &txn.repo, &txn.index, border.as_ref())?;
    // Git cleans before it resets, by the rules as they are now: what a stashed `.gitignore` ignores stays
    let mut folders = Vec::new();
    if include_untracked {
        // (the empty folder of a submodule that is not checked out is the submodule's)
        let any_case = crate::ref_store::refs::disk_ignores_case(txn.repo.commondir());
        let paths = txn.index.iter().filter(|entry| entry.mode == GITLINK).map(|entry| entry.path);
        let submodules = SubmoduleFolders::new(paths, any_case);
        let composes = txn.repo.config().is_ok_and(|config| crate::same_names::composes(&config));
        folders = IgnoreSetup::of(git, location, &txn.repo)
            .and_then(|rules| folders_not_ignored(&rules, &workdir, &submodules, composes))
            .map_err(|decline| unsupported_error(OP, format!("{decline}; nothing was changed")))?;
    }
    refuse_a_second_stash(git, &txn.repo, location, (index_tree, work_tree, untracked_tree), head_id)?;
    step("stash:proved")?;
    cancel.check()?;
    if has_large {
        // (Cancel was offered for them, and what follows is not stopped)
        progress.inspect(|progress| progress(Progress::phase(Progress::FINISHING, false)));
    }

    // the stash: objects, then the reference
    let repo = &txn.repo;
    let commit = |tree: Oid, parents: &[Oid], text: &str| -> Result<Oid> {
        let tree = repo.find_tree(tree).map_err(|e| native_write::fatal(&e))?;
        let parents: Vec<git2::Commit<'_>> = parents
            .iter()
            .map(|id| repo.find_commit(*id))
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| native_write::fatal(&e))?;
        let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
        repo.commit(None, &author, &committer, text, &tree, &parents).map_err(|e| native_write::fatal(&e))
    };
    step("stash:objects")?;
    let index_commit = commit(index_tree, &[head_id], &format!("index on {place}\n"))?;
    let mut parents = vec![head_id, index_commit];
    if let Some(tree) = untracked_tree {
        parents.push(commit(tree, &[], &format!("untracked files on {place}\n"))?);
    }
    let work_commit = commit(work_tree, &parents, &stash_message)?;
    batch.finish()?;
    step("stash:ref")?;
    let expected = match repo.refname_to_id("refs/stash") {
        Ok(id) => Some(id),
        Err(e) if e.code() == git2::ErrorCode::NotFound => None,
        Err(e) => return Err(nothing_changed(format!("cannot read refs/stash: {}", e.message()))),
    };
    crate::ref_store::stash_log::push_entry(
        &location.common_directory,
        expected,
        work_commit,
        &log_identity(&committer),
        &stash_message,
        (&mut hooks, cancel),
    )?;
    let taken_back = |error: anyhow::Error| -> anyhow::Error {
        // nothing of the working folder changed: the stash is taken out again, so that a second push is not a copy
        // (its hook is asked again, and can say no)
        match crate::ref_store::stash_log::drop_entry(git, location, 0, &work_commit.to_string(), &Cancel::new()) {
            Ok(true) => error,
            Ok(false) => error.context("The stash was made and is in the list; the files were not changed."),
            Err(why) => error
                .context(format!("The stash was made and stays in the list ({why:#}); the files were not changed.")),
        }
    };

    // the files: HEAD's, and the untracked ones gone
    if let Err(error) = step("stash:files") {
        return Err(taken_back(error));
    }
    let applied = match txn.move_files(token.of_stash(work_commit), None) {
        Ok(applied) => applied,
        Err(stopped) => {
            if stopped.changed {
                return Err(partial_error(OP, format!("{}. {}", stopped.cause, complete(&stash_message))));
            }
            return Err(taken_back(stopped.unchanged(nothing_changed(&stopped.cause))));
        }
    };
    // (the refresh knew nothing of the files the reset writes)
    txn.mark_fresh(applied.written.iter().cloned());
    // `reset --hard` leaves the index with its cache tree primed (HEAD's tree), which Git's own next read uses
    if applied.notices.is_empty() {
        remove_empty_folders(&workdir, &folders);
    }
    let saved = failpoint("stash:index").map_err(|e| e.to_string()).and_then(|()| {
        if let Some(border) = &border {
            border.settle(&mut txn).map_err(|e| e.message().to_string())?;
        }
        txn.without_repository(|index| set_aside.iter().try_for_each(|entry| index.add(entry)))
            .map_err(|e| e.message().to_string())?;
        if border.is_some() {
            // (a file outside that was missing is left out now, and Git removes the empty folders above it)
            let missing = tracked.iter().filter(|c| c.worktree_code == 'D').map(|c| c.path.as_str());
            let is_left_out =
                |path: &&str| txn.index.get_path(Path::new(path), 0).is_some_and(|entry| left_out(&entry));
            sparse_move::remove_empty_folders(&workdir, missing.filter(is_left_out), &[]);
        }
        txn.write_tree_known_as(head_tree).map_err(|e| e.message().to_string())?;
        txn.commit_if_changed().map(|_| ()).map_err(|e| e.message().to_string())
    });
    if let Err(cause) = saved {
        return Err(partial_error(OP, format!("The index could not be saved ({cause}). {}", complete(&stash_message))));
    }
    // (Git writes the index several times on the way, and runs the hook each time; here it is written once)
    native_write::hooks::index_changed(&mut hooks, true);
    if applied.notices.is_empty() {
        worktree_writer::forget_record(location.git_directory.as_path());
    }
    // `git reset --hard` leaves the commit it moved from in ORIG_HEAD, and a line in HEAD's reflog (the checkout's own:
    // a linked worktree has its own HEAD log)
    record_reset_to_head(
        &location.git_directory,
        head_id,
        matches!(head, HeadState::Branch { .. }),
        &repo_config_flag,
        &committer,
    );
    if !applied.notices.is_empty() {
        return Err(partial_error(
            OP,
            format!(
                "These files could not be reverted and were left as they are: {}. {} (Of a file that was changed while \
                 the stash was made it holds the earlier version.)",
                applied.notices.join("; "),
                complete(&stash_message)
            ),
        ));
    }
    // (the last thing, as with Git: whatever stops the push before this leaves them, and the next commit, switch or stash
    // takes them away; test `what_a_stop_left_goes_with_the_stash_and_stays_without_one`)
    let _ = failpoint("stash:left-files");
    native_write::branches::clear_branch_state(&location.git_directory);
    Ok(StashPushResult { created: true, id: Some(work_commit.to_string()), left, with_a_git })
}

/// Those of the tracked files `paths` that are not as the index has them.
fn changed_among(txn: &IndexTxn, paths: &[&str]) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut options = git2::DiffOptions::new();
    options.disable_pathspec_match(true).include_typechange(true);
    for path in paths {
        options.pathspec(path).map_err(|e| native_write::fatal(&e))?;
    }
    let changed =
        txn.repo.diff_index_to_workdir(Some(&txn.index), Some(&mut options)).map_err(|e| native_write::fatal(&e))?;
    let names = changed.deltas().filter_map(|delta| delta.old_file().path()?.to_str().map(str::to_string));
    Ok(names.filter(|name| paths.contains(&name.as_str())).collect())
}

/// What is true of a stash whose files or index could not all be put back to HEAD.
fn complete(message: &str) -> String {
    format!(
        "The stash “{message}” was made (it is the newest one) and holds all of your changes, also those that still show in \
         the working folder: nothing has to be stashed again. To get everything back, discard what is left and apply that \
         stash."
    )
}

/// A stash was made and the folder could not be cleared after it: when all that is left is in that stash, another one would
/// be a part of it, on top of the list (test `stashing_again_after_a_stop_is_refused_and_names_the_complete_stash`).
fn refuse_a_second_stash(
    git: &Git,
    repo: &Repository,
    location: &RepositoryLocation,
    (index, work, untracked): (Oid, Oid, Option<Oid>),
    head: Oid,
) -> Result<()> {
    let Some((made, reverted)) = worktree_writer::stash_of_record(repo) else { return Ok(()) };
    let listed = git.stashes(location)?;
    let Some(entry) = listed.into_iter().find(|entry| entry.id == made.to_string()) else { return Ok(()) };
    let same = || -> std::result::Result<bool, git2::Error> {
        let stash = repo.find_commit(made)?;
        if stash.parent_id(0)? != head {
            return Ok(false);
        }
        let mut of_head = TreePaths::of(repo, repo.find_commit(head)?.tree_id())?;
        let (mut of_index, index) = (TreePaths::of(repo, index)?, repo.find_tree(index)?);
        let at = |tree: &mut TreePaths<'_>, path: &str| tree.get(path).ok().flatten();
        for change in checkout_guards::changes(repo, Some(&stash.parent(1)?.tree()?), &index)
            .map_err(|e| git2::Error::from_str(&format!("{e:#}")))?
        {
            if at(&mut of_index, &change.path) != at(&mut of_head, &change.path) {
                return Ok(false);
            }
        }
        let (mut of_work, work) = (TreePaths::of(repo, work)?, repo.find_tree(work)?);
        for change in checkout_guards::changes(repo, Some(&stash.tree()?), &work)
            .map_err(|e| git2::Error::from_str(&format!("{e:#}")))?
        {
            // (HEAD's, or only what is staged, which the first comparison has judged)
            let (now, before) = (at(&mut of_work, &change.path), at(&mut of_head, &change.path));
            // (a file that could not be made again after its changed version had gone is no deletion of the person's)
            // (nor is one a change of the person's that was cut off with the process while it was made again)
            let is_begun = |now: Oid| -> std::result::Result<bool, git2::Error> {
                let Some((whole, _)) = before else { return Ok(false) };
                let (now, whole) = (repo.find_blob(now)?, repo.find_blob(whole)?);
                let begin = now.content().strip_suffix(b"\r").unwrap_or(now.content());
                Ok(now.size() < whole.size() && whole.content().starts_with(begin))
            };
            let not_made = reverted.contains(&change.path)
                && match now {
                    None => true,
                    Some((id, mode)) => mode & 0o170000 == 0o100000 && is_begun(id)?,
                };
            if !not_made && now != before && now != at(&mut of_index, &change.path) {
                return Ok(false);
            }
        }
        let Some(untracked) = untracked.map(|id| repo.find_tree(id)).transpose()? else { return Ok(true) };
        let mut of_stash = stash.parent(2).and_then(|commit| TreePaths::of(repo, commit.tree_id())).ok();
        let mut all_there = true;
        untracked.walk(git2::TreeWalkMode::PreOrder, |folder, entry| {
            if entry.kind() != Some(git2::ObjectType::Tree) {
                let path = entry.name().ok().map(|name| format!("{folder}{name}"));
                let kept = path.and_then(|path| at(of_stash.as_mut()?, &path));
                all_there &= kept == Some((entry.id(), entry.filemode().cast_unsigned()));
            }
            git2::TreeWalkResult::Ok
        })?;
        Ok(all_there)
    };
    if !same().map_err(|e| native_write::fatal(&e))? {
        return Ok(());
    }
    let place = if entry.index == 0 { "the newest one".to_string() } else { entry.name() };
    Err(git_error(
        format!(
            "The stash “{}” ({place}) already holds everything that is left in the working folder: the attempt to make it \
             stopped before the folder was cleared. Discard what is left, and apply that stash to get everything back. \
             Nothing was changed.",
            entry.subject
        ),
        1,
    ))
}

/// The folders of the index's submodules, by the name they have on the disk: one that ignores case may spell a folder
/// in other capitals than the index does.
struct SubmoduleFolders {
    paths: BTreeSet<Vec<u8>>,
    any_case: bool,
}

impl SubmoduleFolders {
    fn new(paths: impl Iterator<Item = Vec<u8>>, any_case: bool) -> SubmoduleFolders {
        let spelled = |path: Vec<u8>| if any_case { path.to_ascii_lowercase() } else { path };
        SubmoduleFolders { paths: paths.map(spelled).collect(), any_case }
    }

    fn holds(&self, folder: &str) -> bool {
        match self.any_case {
            true => self.paths.contains(folder.to_ascii_lowercase().as_bytes()),
            false => self.paths.contains(folder.as_bytes()),
        }
    }
}

/// The folders `git clean -d` goes into, each before those in it. Ignored folders, links and other repositories stay as they
/// are, with everything in them (an ignored folder can hold any number of files). `submodules`: the folders that are
/// submodules.
fn folders_not_ignored(
    rules: &IgnoreSetup,
    workdir: &Path,
    submodules: &SubmoduleFolders,
    composes: bool,
) -> std::result::Result<Vec<String>, Decline> {
    let mut found: Vec<String> = Vec::new();
    // (as the folder lists it, and as it counts for the rules)
    let mut waiting = vec![(String::new(), String::new())];
    while let Some((relative, counts)) = waiting.pop() {
        let folder = workdir.join(&relative);
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            // (the listing says of nearly every file what it is; where it doesn't know, this asks the disk)
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if relative.is_empty() && name == ".git" {
                continue;
            }
            let below = |folder: &str, name: &str| match folder.is_empty() {
                true => name.to_string(),
                false => format!("{folder}/{name}"),
            };
            let child = below(&relative, name);
            let counted = below(&counts, &crate::same_names::listed(&folder, name, composes));
            if submodules.holds(&counted) || workdir.join(&child).join(".git").exists() {
                continue;
            }
            if !rules.excludes(&counted, true)? {
                found.push(child.clone());
                waiting.push((child, counted));
            }
        }
    }
    Ok(found)
}

fn is_plain_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Those of the folders above `untracked` that have a `.git` and no tracked file, each with a slash behind it; the status
/// has said already that none of them is a repository.
fn folders_with_a_git(repo: &Repository, workdir: &Path, untracked: &[&str]) -> Result<Vec<String>> {
    let mut known: HashMap<&str, bool> = HashMap::new();
    let mut found = Vec::new();
    let mut index = None;
    for path in untracked {
        for (at, _) in path.match_indices('/') {
            let (folder, below) = (&path[..at], &path[..=at]);
            let is_one = match known.get(folder) {
                Some(is_one) => *is_one,
                None => {
                    let is_one = workdir.join(folder).join(".git").symlink_metadata().is_ok() && {
                        let index = match &mut index {
                            Some(index) => index,
                            none => none.insert(repo.index().map_err(|e| native_write::fatal(&e))?),
                        };
                        index.find_prefix(below).is_err()
                    };
                    if is_one {
                        found.push(below.to_string());
                    }
                    known.insert(folder, is_one);
                    is_one
                }
            };
            if is_one {
                break;
            }
        }
    }
    Ok(found)
}

/// Removes those of `folders` that hold nothing (the ones an untracked file left empty, and the ones that were empty), the
/// deepest first. One that is not empty is never touched (`remove_dir` fails on it).
fn remove_empty_folders(workdir: &Path, folders: &[String]) {
    for folder in folders.iter().rev() {
        let path = workdir.join(folder);
        let _ = failpoint(&format!("stash:folder:{folder}"));
        let empty = std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none());
        if empty && is_plain_folder(&path) {
            let _ = std::fs::remove_dir(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Opposites, SubmoduleFolders, first_opposite};

    /// The answer for each pair of paths, one after the other.
    fn by_pairs(absent: &[&str], staged: &[Vec<u8>], fold: bool) -> Option<(usize, Option<Vec<u8>>)> {
        let below =
            |path: &[u8], folder: &[u8]| path.strip_prefix(folder).is_some_and(|rest| rest.first() == Some(&b'/'));
        let opposite = |one: &[u8], other: &[u8]| below(one, other) || below(other, one);
        absent.iter().enumerate().find_map(|(at, path)| {
            if staged.iter().any(|other| opposite(path.as_bytes(), other)) {
                return Some((at, None));
            }
            let folded =
                |other: &&Vec<u8>| opposite(&path.as_bytes().to_ascii_lowercase(), &other.to_ascii_lowercase());
            staged.iter().find(folded).filter(|_| fold).map(|other| (at, Some(other.clone())))
        })
    }

    /// Every index of up to three of these paths beside every one or two others that are on the disk.
    #[test]
    fn a_file_in_the_place_of_a_folder_is_found_as_by_each_pair() {
        let names = ["a", "A", "a-", "a/b", "A/b", "a/B", "a/b/c", "a/B/c", "a-/b", "b", "b/a", "B/a/c"];
        let sets = |most: usize| {
            let mut sets: Vec<Vec<&str>> = vec![Vec::new()];
            for _ in 0..most {
                let longer = |set: &Vec<&'static str>| names.map(|name| [set.as_slice(), &[name]].concat());
                sets.extend(sets.iter().flat_map(longer).collect::<Vec<_>>());
            }
            sets.sort();
            sets.dedup();
            sets
        };
        let (mut exact, mut folded, mut none) = (0, 0, 0);
        for absent in sets(2) {
            for staged in sets(3) {
                let staged: Vec<Vec<u8>> = staged.iter().map(|name| name.as_bytes().to_vec()).collect();
                for fold in [false, true] {
                    let found = first_opposite(&absent, &staged, fold);
                    let opposites = Opposites::of(&absent, fold);
                    let has = staged.iter().any(|path| opposites.has(path));
                    assert_eq!(has, found.is_some(), "{absent:?} {staged:?} {fold}");
                    assert_eq!(found, by_pairs(&absent, &staged, fold), "{absent:?} {staged:?} {fold}");
                    match found {
                        None => none += 1,
                        Some((_, None)) => exact += 1,
                        Some(_) => folded += 1,
                    }
                }
            }
        }
        assert!(exact > 1000 && folded > 1000 && none > 1000, "{exact} {folded} {none}");
    }

    /// An ignored folder stays, empty or not, also where the disk lists its name with the accents in pieces and the rule has them
    /// in one.
    #[cfg(unix)]
    #[test]
    fn an_ignored_folder_with_an_accent_is_left_alone() {
        crate::network_stage::in_own_process(
            "native_stash_push::tests::an_ignored_folder_with_an_accent_is_left_alone",
            || {
                use super::folders_not_ignored;
                use crate::index_tests::common::{self, Sandbox};
                use crate::native_ignore::IgnoreSetup;
                let sandbox = Sandbox::new("stash_spelling");
                let repo = sandbox.init("repo");
                sandbox.write(&repo, ".gitignore", "cach\u{e9}.d/\n");
                for name in ["cache\u{301}.d", "in.e\u{301}/cache\u{301}.d", "sub.e\u{301}", "other.e\u{301}"] {
                    std::fs::create_dir_all(repo.join(name)).unwrap();
                }
                let git = common::native([]);
                let rules = IgnoreSetup::new(&git, &git.open(&repo).unwrap()).unwrap();
                let submodules = SubmoduleFolders::new(["sub.\u{e9}".as_bytes().to_vec()].into_iter(), false);
                crate::same_names::AS_A_MAC.set(true);
                let mut found = folders_not_ignored(&rules, &repo, &submodules, true).unwrap();
                crate::same_names::AS_A_MAC.set(false);
                found.sort();
                assert_eq!(found, ["in.e\u{301}", "other.e\u{301}"]);
            },
        );
    }

    #[test]
    fn a_submodules_folder_is_known_in_other_capitals_only_where_the_disk_ignores_case() {
        let folders = |any_case| SubmoduleFolders::new([b"Deep/Sub".to_vec()].into_iter(), any_case);
        assert!(folders(false).holds("Deep/Sub") && !folders(false).holds("deep/sub"));
        assert!(folders(true).holds("Deep/Sub") && folders(true).holds("deep/sub"));
        assert!(!folders(true).holds("deep"), "the folder it is in is not the submodule's");
    }
}
