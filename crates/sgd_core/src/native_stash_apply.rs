//! `git stash apply [--index]` (and the first half of a pop) without a Git program, for a merge that has no conflicts.
//!
//! What Git does (`builtin/stash.c`, `do_apply_stash`): `c_tree` is the tree of the *index* as it is now; the merge is
//! `c_tree` with the stash's working tree `W` as the other side and the stash's base commit (its first parent, the
//! commit HEAD was at) as the base. The merged files are written to the working folder, and then the index is set:
//! with `--index` and a staged state to bring back, to `c_tree` plus the staged changes of the stash (the diff from the
//! base to the stash's index commit, applied to the index with `git apply --cached`; when that does not apply Git
//! says "Conflicts in index" and the caller tries again without `--index`); otherwise to what it was, plus the files
//! the merge added (staged). The untracked files of a stash made with `--include-untracked` are written first, and
//! Git refuses to write over a file that is there ("<path> already exists, no checkout").
//!
//! Here the merge is [`merge_compute::compute_with_base`](crate::native_write::merge_compute::compute_with_base), and
//! the files are the proof and the writer ([`prove_move`], [`apply`](crate::native_write::worktree_writer::apply)) as
//! for a branch switch: the move is from `c_tree` to the merged tree, so a file that holds anything but what the index
//! says is refused in Git's words ("Your local changes to the following files would be overwritten by merge").
//!
//! **Refused by name, before anything changes:** a merge with conflicts (the writer of conflict markers is not here yet),
//! a merge the computation does not reproduce exactly (its `reason` is named), a staged change of the stash to a text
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
use crate::model::{RepositoryLocation, StashApplyResult, StashEntry};
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::declined;
use crate::native_write::guards;
use crate::native_write::identity::{self, Role};
use crate::native_write::index_txn::{IndexTxn, PushedOut};
use crate::native_write::merge_compute;
use crate::native_write::refs::HeadState;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{IndexEntry, IndexTime, ObjectType, Oid, Repository, Signature, Time, TreeWalkMode, TreeWalkResult};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OP: &str = "apply a stash";
const WORDING: Wording = Wording {
    verb: "merge",
    keep_advice: "Please commit your changes or stash them before you merge.",
    move_advice: "Please move or remove them before you merge.",
    during: "the stash was being applied",
    submodule_gone: "is not in the stash",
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
fn log_index_reset(git: &Git, location: &RepositoryLocation, repo: &Repository, head: Option<Oid>) -> Result<()> {
    let head_state = HeadState::read(repo)?;
    let logging = repo.config().ok().and_then(|c| c.get_string("core.logallrefupdates").ok());
    if let Some(head_id) = head {
        let config = repo.config().map_err(|e| native_write::fatal(&e))?;
        let committer = identity::signature(
            git,
            Role::Committer,
            &crate::native_stash_push::stash_ident(git, &config, Role::Committer)?,
        )?;
        crate::native_stash_push::record_reset_to_head(
            &location.git_directory,
            head_id,
            matches!(head_state, HeadState::Branch { .. }),
            &logging,
            &committer,
        );
    }
    Ok(())
}

fn head_tree_of(repo: &Repository) -> Option<Oid> {
    let id = repo.head().ok()?.target()?;
    Some(repo.find_commit(id).ok()?.tree_id())
}

/// Git says so after any failed merge of an apply with `--index`.
fn with_index_note(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<crate::process::GitError>() {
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
    if let Some(name) = bad {
        return Err(unsupported_error(
            OP,
            format!("a name that is not text ({name}) is in the stash; nothing was changed"),
        ));
    }
    Ok(out)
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
    // a file that is there or gone already, another link, another commit of a submodule
    Ok(if now == after { Staged::DoesNotApply } else { Staged::Uncertain })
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
/// is empty: Git tries to remove it, warns, and goes on, so such a removal is not a move of any file and is taken out.
fn settle_submodules(workdir: &Path, moves: &mut Vec<Change>) -> Result<()> {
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
            Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                false
            }
            Ok(meta) if meta.is_dir() && !worktree_writer::is_link(&meta, &folder) => {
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
    Ok(())
}

/// `git stash apply [--index]` of `stash`, under the repository's write lock. With `drop` (a pop) the entry goes after
/// the files and the index are in place.
pub(crate) fn apply(
    git: &Git,
    location: &RepositoryLocation,
    stash: &StashEntry,
    drop: bool,
    cancel: &Cancel,
) -> Result<StashApplyResult> {
    cancel.check()?;
    // (what the engine cannot do is said before what is wrong with the entry)
    guards::refuse_sparse_checkout(&declined::before_any_change(native_write::open_for_write(git, location, OP))?, OP)?;
    // the entry is still what the caller saw
    let listed = git.stashes(location)?;
    if !listed.get(stash.index).is_some_and(|entry| entry.id.eq_ignore_ascii_case(&stash.id)) {
        return Err(git_error(crate::stash::STASH_LIST_CHANGED, 1));
    }
    apply_commit(git, location, &stash.id, true, drop.then_some(stash), cancel)
}

/// [`apply`] of the stash commit `id`, in the list or not (a merge's autostash is not). `with_index`: bring back what was
/// staged as staged. `drop`: the entry of the list that goes once everything is in place.
pub(crate) fn apply_commit(
    git: &Git,
    location: &RepositoryLocation,
    id: &str,
    with_index: bool,
    drop: Option<&StashEntry>,
    cancel: &Cancel,
) -> Result<StashApplyResult> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    guards::refuse_sparse_checkout(&repo, OP)?;
    let work_id = Oid::from_str(id).map_err(|e| native_write::fatal(&e))?;
    let work = repo.find_commit(work_id).map_err(|e| native_write::fatal(&e))?;
    let parents: Vec<Oid> = work.parent_ids().collect();
    if parents.len() < 2 || parents.len() > 3 {
        return Err(unsupported_error(OP, "the stash commit does not have the form Git makes; nothing was changed"));
    }
    let base_commit = repo.find_commit(parents[0]).map_err(|e| native_write::fatal(&e))?;
    let index_commit = repo.find_commit(parents[1]).map_err(|e| native_write::fatal(&e))?;
    let b_tree = base_commit.tree_id();
    let i_tree = index_commit.tree_id();
    let w_tree = work.tree_id();
    let untracked_tree = match parents.get(2) {
        Some(id) => Some(repo.find_commit(*id).map_err(|e| native_write::fatal(&e))?.tree_id()),
        None => None,
    };
    let staged = with_index && b_tree != i_tree;

    let workdir = native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write"));
    let mut txn = IndexTxn::begin(&workdir, OP)?;
    if txn.index.has_conflicts() {
        return Err(git_error("Resolve the conflicts in this checkout before applying a stash.", 1));
    }
    for entry in txn.index.iter() {
        if entry.flags & 0x8000 != 0 || entry.flags_extended & 0x4000 != 0 || entry.flags_extended & 0x2000 != 0 {
            return Err(unsupported_error(
                OP,
                format!(
                    "{} is marked assume-unchanged, skip-worktree or intent-to-add, which is not handled here; nothing was changed",
                    String::from_utf8_lossy(&entry.path)
                ),
            ));
        }
    }
    let c_tree = txn.index.write_tree_to(&txn.repo).map_err(|e| native_write::fatal(&e))?;

    // the untracked files of the stash: written first by Git, and never over a file that is there
    let mut restored: BTreeMap<String, (Oid, u32)> = BTreeMap::new();
    if let Some(tree) = untracked_tree {
        restored = flatten(&txn.repo, tree)?;
        if restored.values().any(|(_, mode)| *mode == GITLINK) {
            return Err(unsupported_error(
                OP,
                "an untracked folder of the stash holds another repository; nothing was changed",
            ));
        }
        let present: Vec<&String> =
            restored.keys().filter(|path| std::fs::symlink_metadata(workdir.join(path.as_str())).is_ok()).collect();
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
            let mut text = String::new();
            for path in &present {
                text.push_str(&format!("{path} already exists, no checkout\n"));
            }
            text.push_str("error: could not restore untracked files from stash");
            return Err(git_error(text, 1));
        }
    }

    // the staged state of the stash, as `git apply --cached` of its diff would leave the index
    let b_files = flatten(&txn.repo, b_tree)?;
    let i_files = flatten(&txn.repo, i_tree)?;
    let mut staged_paths: BTreeMap<String, Option<(Oid, u32)>> = BTreeMap::new();
    let mut index_restored = true;
    let bring_back = staged && c_tree != i_tree;
    if bring_back {
        let settings = PatchSettings::read(&repo.config().map_err(|e| native_write::fatal(&e))?)?;
        let paths: BTreeSet<&String> = b_files.keys().chain(i_files.keys()).collect();
        let mut uncertain: Option<String> = None;
        for path in paths {
            let (before, after) = (b_files.get(path).copied(), i_files.get(path).copied());
            if before == after {
                continue;
            }
            let now = txn.index.get_path(Path::new(path), 0).map(|entry| (entry.id, entry.mode));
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
                    "error: Your local changes to the following files would be overwritten by merge:\n  {}\nIndex was not unstashed.",
                    names.join("\n  ")
                ),
                1,
            ));
        }
    }
    let with_staged_state = bring_back && index_restored;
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
            return Err(unsupported_error(OP, refusal.to_string()));
        }
        Err(error) => return Err(error),
    };
    if !computed.is_clean() {
        let names: Vec<String> =
            computed.conflicts.iter().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
        return Err(unsupported_error(
            OP,
            format!(
                "the stash conflicts with the files in {}, and conflicts of a stash are not written into the files here; \
                 nothing was changed",
                names.join(", ")
            ),
        ));
    }
    let merged = computed.write_tree(&txn.repo)?;
    cancel.check()?;
    // the move: from the index's tree to the merged one, and the untracked files as additions
    let from = txn.repo.find_tree(c_tree).map_err(|e| native_write::fatal(&e))?;
    let to = txn.repo.find_tree(merged).map_err(|e| native_write::fatal(&e))?;
    let mut moves: Vec<Change> = checkout_guards::changes_for(&txn.repo, Some(&from), &to, OP)?;
    if let Some(refusal) = merge_compute::case_clash(&txn.repo, &to, &moves)? {
        return Err(unsupported_error(OP, refusal.to_string()));
    }
    std::mem::drop((from, to));
    settle_submodules(&workdir, &mut moves)?;
    if with_staged_state {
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
    for (path, target) in &restored {
        moves.push(Change { path: path.clone(), old: None, new: Some(*target) });
    }
    let opened = git.open(&workdir)?;
    let request = MoveRequest { git, location: &opened, operation: OP, wording: WORDING, changes: &moves };
    let proved = prove_move(&request, &txn.repo, &txn.index).map_err(with_index_note);
    // Git resets the index first, whatever its merge says then; a decline of this engine changes nothing, the log neither
    if with_staged_state && !matches!(&proved, Err(error) if crate::unsupported(error).is_some()) {
        log_index_reset(git, location, &repo, head)?;
    }
    let token = proved?;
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
    if let Err(error) = native_write::staging::smudge_racy_entries(&mut txn, git, OP) {
        return Err(nothing_changed(format!("the index could not be compared with the files ({})", error.message())));
    }
    let applied = match worktree_writer::apply(token, &mut txn.index) {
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
            return Err(nothing_changed(stopped.cause));
        }
    };
    if !applied.notices.is_empty() {
        return Err(partial_error(
            OP,
            format!(
                "These files could not be written and were left as they are: {}. The other files of the stash are in \
                 the working folder, the index was not changed, and the stash is kept.",
                applied.notices.join("; ")
            ),
        ));
    }

    // Git's merge leaves the tree it merged in AUTO_MERGE (what `git diff AUTO_MERGE` reads), when it changed anything
    if w_tree != b_tree {
        step("stash-apply:auto-merge").map_err(|e| {
            partial_error(
                OP,
                format!("The files of the stash are in the working folder; {e}. Apply it again to finish."),
            )
        })?;
        std::fs::write(location.git_directory.join("AUTO_MERGE"), format!("{merged}\n")).map_err(|e| {
            partial_error(
                OP,
                format!("The files of the stash are in the working folder, but AUTO_MERGE could not be written ({e})."),
            )
        })?;
    }
    // the files the write made are up to date, as Git marks them (a converted one keeps its size)
    txn.mark_fresh(applied.written.iter().cloned());
    // the index: the files the stash only changes stay as they were, the files it adds are staged, and the staged
    // state comes back where it could
    let restored_paths: BTreeSet<&String> = restored.keys().collect();
    let saved = failpoint("stash-apply:index").map_err(|e| e.to_string()).and_then(|()| {
        for change in &moves {
            let path = Path::new(&change.path);
            if with_staged_state && staged_paths.contains_key(&change.path) {
                // the staged state sets this entry (below), and keeps the one the writer made when it is the same
                continue;
            }
            if restored_paths.contains(&change.path) {
                // untracked files stay untracked
                let _ = txn.index.remove_path(path);
            } else if let Some(original) = originals.get(&change.path) {
                // a file the stash only changes or deletes keeps the entry it had (id and mode, as Git reads it back
                // from the tree, without the file's stat): the change is not staged
                let _ = txn.index.remove_path(path);
                txn.index
                    .add(&entry_of(&change.path, original.id, original.mode))
                    .map_err(|e| e.message().to_string())?;
            } else if with_staged_state {
                // a file the stash adds is staged only if the stash's index had it (below)
                let _ = txn.index.remove_path(path);
            }
            // otherwise the file is new, and the writer's entry (staged, with the file's stat) stays
        }
        for entry in set_aside.values() {
            txn.index.add(entry).map_err(|e| e.message().to_string())?;
        }
        if with_staged_state {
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
        txn.index.write_tree_to(&txn.repo).map_err(|e| e.message().to_string())?;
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
    worktree_writer::forget_record(location.git_directory.as_path());
    // everything is in place: a failure to take the entry out of the list is not "nothing was changed"
    let dropped = if let Some(stash) = drop {
        match git
            .open(&workdir)
            .and_then(|current| crate::ref_store::stash_log::drop_entry(git, &current, stash.index, &stash.id))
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
    Ok(StashApplyResult { index_restored: index_restored || !staged, conflicts: Vec::new(), dropped })
}
