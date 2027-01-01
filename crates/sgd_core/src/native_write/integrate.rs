//! `git merge --ff --no-edit -- <name>` (`merge_state::name_of_branch`) without a Git program: up to date, fast-forward, a merge commit,
//! and a merge that stops on conflicts (the files with markers, the index with its stages, `MERGE_HEAD` and the rest).
//!
//! The merge is computed in memory by [`merge_compute`](super::merge_compute) (what it cannot answer exactly like Git is
//! refused by name before anything is written); the working folder and the index change through the one writer
//! ([`worktree_guard::prove_move`] and [`worktree_writer::apply`]), so a file with local changes, an untracked file in
//! the way and the other things the switch guards against are refused in Git's words, and a file saved during the move
//! is kept.
//!
//! The `reference-transaction` hook is asked about `ORIG_HEAD` first, then before a file changes about `AUTO_MERGE`, or of a
//! fast-forward about the branch (Git asks after the files); about the branch of a merge commit after the files, as with
//! Git: a refusal there leaves the merge in progress.
//!
//! What is not reproduced is refused by name: a link that conflicts, and the conflicts of a merge whose renames were
//! lifted (the messages of those are not worded here).

use super::checkout_guards::{self, Change};
use super::commit::{Cleanup, cleaned, complete_line, git_path};
use super::guards;
use super::head::HeadLock;
use super::hooks::{HookSet, RefTransaction, Strength};
use super::identity::{self, Ident, Role};
use super::index_txn::{IndexTxn, SeenIndex, Settings, file_is_executable, stat_entry};
use super::interrupted_merge::{Pending, Plan};
use super::kept_trees;
use super::merge_compute::{BuiltIn, Computed, MergedEntry, compute_unless};
use super::merge_state::{self, Labels, MergeStop, Style};
use super::refs::{HeadState, subject};
use super::signing::{self, ChangedMeanwhile, NewCommit, NotSigned, Signer, Waiting};
use super::sparse_move::{self, Border, Conflicts};
use super::staging::ConversionNames;
use super::takeover::Stored;
use super::worktree_guard::{self, MoveRequest, Wording};
use super::{rewrite, worktree_writer};
use crate::ancestry::leads_to;
use crate::config_value::{self, Choose as _};
use crate::errors::{git_error, unsupported_error};
use crate::lfs::bring;
use crate::model::{MergeSource, RepositoryLocation};
use crate::progress::Progress;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Index, IndexEntry, IndexTime, Oid, Repository};
use std::collections::BTreeSet;
use std::rc::Rc;

pub(super) const MERGE_WORDING: Wording = Wording {
    verb: "merge",
    keep_advice: "Please commit your changes or stash them before you merge.",
    move_advice: "Please move or remove them before you merge.",
    spelling_advice: crate::native_write::worktree_guard::RENAME_IT,
    during: "the merge was being made",
    submodule_gone: None,
    working_file_attributes_first: false,
    whole_folder: false,
};

const HOOKS: [&str; 6] = [
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-merge",
    "post-index-change",
    "reference-transaction",
];

fn io_failure(what: &str, error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: {what}: {error}"), 128)
}

/// What `reference-transaction` is asked before a merge, a fast-forward or a pick changes a file. [`land_changes`] asks,
/// once it is proved that the files can change; a refusal or a Cancel leaves them as they are. Unless it is
/// [`done`](Self::done), the hook hears `aborted` in the end.
pub(super) struct Question<'a> {
    pub hooks: &'a mut HookSet,
    transaction: RefTransaction,
    cancel: &'a Cancel,
    open: bool,
}

impl<'a> Question<'a> {
    pub(super) fn new(hooks: &'a mut HookSet, transaction: RefTransaction, cancel: &'a Cancel) -> Question<'a> {
        Question { hooks, transaction, cancel, open: false }
    }

    /// Asks, once.
    fn ask(&mut self) -> Result<()> {
        if !self.open {
            self.transaction.prepare(self.hooks, self.cancel)?;
            self.open = true;
        }
        Ok(())
    }

    fn done(&mut self) {
        if std::mem::take(&mut self.open) {
            self.transaction.committed(self.hooks);
        }
    }
}

impl Drop for Question<'_> {
    fn drop(&mut self) {
        if self.open {
            self.transaction.aborted(self.hooks);
        }
    }
}

/// `ORIG_HEAD` as a merge writes it before it looks at the files.
fn write_orig_head(repo: &Repository, head: Oid, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
    RefTransaction::creation(head, "ORIG_HEAD")
        .around(hooks, cancel, || write_state_file(repo.path(), "ORIG_HEAD", format!("{head}\n").as_bytes()))
}

/// Whether `error` stands in its own words, without Git's last line for the operation.
pub(super) fn says_all(error: &anyhow::Error) -> bool {
    error.downcast_ref::<crate::Unsupported>().is_some()
        || super::partial_write(error).is_some()
        || super::lock_held(error).is_some()
        || super::hooks::hook_failed(error).is_some()
        || crate::is_cancelled(error)
}

/// A conflict stage of the merged index as an index entry.
pub(super) fn stage_entry(entry: &MergedEntry) -> IndexEntry {
    IndexEntry {
        ctime: IndexTime::new(0, 0),
        mtime: IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: entry.mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id: entry.id,
        flags: ((entry.stage & 3) << 12) | (entry.path.len().min(0xfff) as u16),
        flags_extended: 0,
        path: entry.path.clone(),
    }
}

/// The working folder's tree for a computed merge: the merged entries, and for each conflicted path what Git leaves in
/// the working folder (the three versions with markers; the one version there is when a side deleted the file). The
/// conflicted paths come back with the lines of Git's report.
pub(crate) struct Worked {
    pub tree: Oid,
    pub conflicted: Vec<String>,
    /// `Auto-merging` and `CONFLICT` lines, sorted by path.
    pub report: Vec<String>,
    /// The stages of the conflicted paths.
    pub stages: Vec<MergedEntry>,
}

pub(crate) fn worked_tree(
    repo: &Repository,
    computed: &Computed,
    labels: &Labels,
    style: Style,
    operation: &str,
) -> Result<Worked> {
    let mut entries: Vec<(Vec<u8>, u32, Oid)> = Vec::new();
    let mut conflicted: Vec<String> = Vec::new();
    // a file's lines in Git's order: what became of its move, that it cannot be merged, `Auto-merging`, the conflict
    const MOVE: u8 = 0;
    const NOT_MERGED: u8 = 1;
    const AUTO_MERGING: u8 = 2;
    const CONFLICT: u8 = 3;
    const CHANGED_TOO: u8 = 4;
    let unnamed = labels;
    let mut report: Vec<(Vec<u8>, u8, String)> = Vec::new();
    let mut rules: Option<super::merge_compute::ContentRules<'_>> = None;
    let refuse = |what: String| unsupported_error(operation.to_string(), format!("{what}; nothing was changed"));
    let settled = super::merge_compute::settled(repo, computed, labels, style)?;
    report.extend(settled.first.into_iter().map(|(path, line)| (path, MOVE, line)));
    report.extend(settled.only_there.into_iter().map(|(path, line)| (path, CHANGED_TOO, line)));
    report.extend(settled.not_merged.into_iter().map(|(path, line)| (path, NOT_MERGED, line)));
    for path in computed.auto_merged.iter().chain(&settled.auto_merged) {
        report.push((path.clone(), AUTO_MERGING, format!("Auto-merging {}", String::from_utf8_lossy(path))));
    }
    let mut marker_size_asked = false;
    let mut at = 0;
    while at < settled.entries.len() {
        let first = &settled.entries[at];
        if first.stage == 0 {
            entries.push((first.path.clone(), first.mode, first.id));
            at += 1;
            continue;
        }
        let mut end = at;
        while end < settled.entries.len() && settled.entries[end].path == first.path {
            end += 1;
        }
        let stages = &settled.entries[at..end];
        at = end;
        let name = String::from_utf8_lossy(&first.path).into_owned();
        let find = |stage: u16| stages.iter().find(|e| e.stage == stage);
        let (base, ours, theirs) = (find(1), find(2), find(3));
        let moved = computed.moves.iter().find(|moved| {
            moved.from == first.path || moved.to == first.path || moved.other.as_ref() == Some(&first.path)
        });
        if let Some(moved) = moved {
            let names = [Some(&moved.from), Some(&moved.to), moved.other.as_ref()];
            if names.into_iter().flatten().any(|name| std::str::from_utf8(name).is_err()) {
                return Err(refuse(format!("'{name}' was moved and conflicts, and a name of it is not readable text")));
            }
        }
        // a conflict of a moved file is told with both names, the old one for the side that did not move it
        let labels = &match moved {
            Some(moved) if moved.other.is_none() && moved.to == first.path => labels.with_names(moved),
            _ => labels.clone(),
        };
        if let Some(moved) = moved
            && let Some(other) = &moved.other
        {
            // moved to two places: the version of each side at its own name, and the old name is only in the index
            match (base, ours, theirs) {
                (Some(_), None, None) if first.path == moved.from => {
                    let [from, to, other] = [&moved.from, &moved.to, other].map(|name| String::from_utf8_lossy(name));
                    report.push((
                        first.path.clone(),
                        CONFLICT,
                        format!(
                            "CONFLICT (rename/rename): {from} renamed to {to} in {} and to {other} in {}.",
                            labels.ours, labels.theirs
                        ),
                    ));
                }
                (None, Some(version), None) if first.path == moved.to => {
                    entries.push((first.path.clone(), version.mode, version.id));
                }
                (None, None, Some(version)) if first.path == *other => {
                    entries.push((first.path.clone(), version.mode, version.id));
                }
                _ => {
                    return Err(refuse(format!("'{name}' was moved and conflicts in a way that cannot be shown here")));
                }
            }
            conflicted.push(name);
            continue;
        }
        if let Some(moved) = moved {
            if first.path != moved.to {
                return Err(refuse(format!("'{name}' was moved and conflicts in a way that cannot be shown here")));
            }
            if moved.deleted {
                let (base, version, mover, other) = match (base, ours, theirs) {
                    (Some(base), Some(version), None) if moved.by_ours => {
                        (base, version, unnamed.ours.as_str(), unnamed.theirs.as_str())
                    }
                    (Some(base), None, Some(version)) if !moved.by_ours => {
                        (base, version, unnamed.theirs.as_str(), unnamed.ours.as_str())
                    }
                    _ => {
                        return Err(refuse(format!(
                            "'{name}' was moved and conflicts in a way that cannot be shown here"
                        )));
                    }
                };
                let from = String::from_utf8_lossy(&moved.from);
                let line =
                    format!("CONFLICT (rename/delete): {from} renamed to {name} in {mover}, but deleted in {other}.");
                report.push((first.path.clone(), CONFLICT, line));
                if base.id != version.id {
                    let line = format!(
                        "CONFLICT (modify/delete): {name} deleted in {other} and modified in {mover}.  Version {mover} of {name} left in tree."
                    );
                    report.push((first.path.clone(), CHANGED_TOO, line));
                }
                entries.push((first.path.clone(), version.mode, version.id));
                conflicted.push(name);
                continue;
            }
        }
        let is_link = |entry: &MergedEntry| entry.mode & 0o170000 == 0o120000;
        let text = match (base, ours, theirs) {
            (_, Some(o), Some(t)) => {
                if is_link(o) || is_link(t) {
                    return Err(refuse(format!("both sides changed the link '{name}'")));
                }
                // the mode of the one side that changed it; ours when both added the file, each with its own
                let mode = if base.is_some_and(|base| base.mode == o.mode) { t.mode } else { o.mode };
                // the name goes to the report and the state files as text
                if std::str::from_utf8(&first.path).is_err() {
                    return Err(refuse(format!("'{name}' conflicts, and its name is not readable text")));
                }
                let content = if base.is_some() { "content" } else { "add/add" };
                let conflict = format!("CONFLICT ({content}): Merge conflict in {name}");
                if o.id == t.id {
                    // only the modes conflict
                    entries.push((first.path.clone(), mode, o.id));
                    conflicted.push(name);
                    report.push((first.path.clone(), CONFLICT, conflict));
                    continue;
                }
                // a file Git does not merge by content: our side stays as it is, and the three versions are staged
                let way = match computed.way(&first.path) {
                    Some(known) => known,
                    None => {
                        if rules.is_none() {
                            rules = Some(super::merge_compute::ContentRules::read(repo)?);
                        }
                        rules.as_ref().map_or(Ok(BuiltIn::Text), |rules| rules.way(&first.path)).map_err(|why| {
                            refuse(format!("'{name}' conflicts, and its attributes cannot be read: {why}"))
                        })?
                    }
                };
                let base_text = base.map(|base| computed.text(repo, base.id)).transpose()?;
                let texts = [base_text.unwrap_or_default(), computed.text(repo, o.id)?, computed.text(repo, t.id)?];
                // Git takes a file with a NUL in its first 8,000 bytes as binary
                let nuls = texts.each_ref().map(|text| text.iter().position(|byte| *byte == 0));
                if way == BuiltIn::Binary || nuls.iter().flatten().any(|at| *at < 8000) {
                    let warning =
                        format!("warning: Cannot merge binary files: {name} ({} vs. {})", labels.ours, labels.theirs);
                    report.push((first.path.clone(), NOT_MERGED, warning));
                    entries.push((first.path.clone(), mode, o.id));
                    conflicted.push(name);
                    report.push((first.path.clone(), CONFLICT, conflict));
                    continue;
                }
                if nuls.iter().any(Option::is_some) {
                    return Err(refuse(format!("'{name}' conflicts and is partly binary")));
                }
                if !marker_size_asked {
                    marker_size_asked = true;
                    if let Some(file) = super::merge_compute::marker_size_attribute(repo, computed)? {
                        return Err(refuse(format!(
                            "'{name}' conflicts, and {file} sets conflict-marker-size, which is not followed here"
                        )));
                    }
                }
                let texts = texts.each_ref().map(|text| text.as_ref());
                let rendered =
                    merge_state::render_texts(texts, labels, style, way == BuiltIn::Union, computed.algorithm)?;
                let blob = repo.blob(&rendered).map_err(|e| super::fatal(&e))?;
                entries.push((first.path.clone(), mode, blob));
                conflict
            }
            (Some(_), Some(o), None) => {
                entries.push((first.path.clone(), o.mode, o.id));
                format!(
                    "CONFLICT (modify/delete): {name} deleted in {} and modified in {}.  Version {} of {name} left in tree.",
                    labels.theirs, labels.ours, labels.ours
                )
            }
            (Some(_), None, Some(t)) => {
                entries.push((first.path.clone(), t.mode, t.id));
                format!(
                    "CONFLICT (modify/delete): {name} deleted in {} and modified in {}.  Version {} of {name} left in tree.",
                    labels.ours, labels.theirs, labels.theirs
                )
            }
            _ => return Err(refuse(format!("'{name}' conflicts in a way that cannot be shown here"))),
        };
        conflicted.push(name);
        if !settled.given_way.contains(&first.path) {
            report.push((first.path.clone(), CONFLICT, text));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let list: Vec<(&[u8], u32, Oid)> = entries.iter().map(|(p, m, i)| (p.as_slice(), *m, *i)).collect();
    let tree = computed.write_entries(repo, &list).map_err(|error| {
        if error.is::<super::merge_compute::BothNames>() { refuse(error.to_string()) } else { error }
    })?;
    report.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let stages = settled.entries.iter().filter(|entry| entry.stage != 0).cloned().collect();
    Ok(Worked { tree, conflicted, report: report.into_iter().map(|(_, _, line)| line).collect(), stages })
}

/// What a move did.
pub(super) struct Landed {
    pub rewritten: bool,
    /// The files that could not be handled and were left as they are, each in a sentence for the person.
    pub notices: Vec<String>,
    /// The index as it was left, where [`NothingStaged`] was asked.
    pub kept: Option<SeenIndex>,
}

/// `error`, of an operation that stopped after its files were written, with the notices of the files left as they are
/// at its end (Git prints its warnings on the same standard error).
fn with_notices(error: anyhow::Error, notices: &[String]) -> anyhow::Error {
    if notices.is_empty() {
        return error;
    }
    let text = said_with(&error.to_string(), notices);
    match error.downcast_ref::<crate::GitError>() {
        Some(git) => git_error(text, git.exit_code),
        // its kind stays readable below the text
        None => error.context(text),
    }
}

/// `text` with each notice on a line of its own after it.
pub(super) fn said_with(text: &str, notices: &[String]) -> String {
    let lines = std::iter::once(text).filter(|text| !text.is_empty()).chain(notices.iter().map(String::as_str));
    lines.collect::<Vec<_>>().join("\n")
}

/// Brings the working folder and the index from HEAD's tree to `worked`, the tree of what the merge leaves in the
/// working folder, and puts the conflict stages in the index. `moved_head` is the commit HEAD is at.
#[allow(clippy::too_many_arguments)]
pub(super) fn land(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Rc<Repository>,
    head_tree: Oid,
    worked: Oid,
    stages: &[&MergedEntry],
    auto_merge: Option<Oid>,
    note: Option<&mut Pending>,
    question: Option<&mut Question<'_>>,
    operation: &str,
    wording: Wording,
    asks: bring::Asks<'_>,
    nothing_staged: Option<NothingStaged>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Landed> {
    let _keeping = kept_trees::keep(repo);
    for tree in [head_tree, worked] {
        kept_trees::check(repo, tree).map_err(|e| super::fatal(&e))?;
    }
    // The merge takes a folder only one side changed without reading it, so this may be the first look into it: one that
    // cannot be read is a refusal by name, which leaves no trace of the operation
    let changes: Vec<Change> =
        checkout_guards::changes_of(repo, Some(head_tree), worked, operation).map_err(|error| {
            if error.downcast_ref::<crate::Unsupported>().is_some() {
                return error;
            }
            crate::errors::unreadable_error(
                operation,
                format!(
                    "a folder of the result cannot be read ({}). Nothing was changed. {}",
                    error.to_string().trim_start_matches("fatal: "),
                    super::merge_compute::LOOK_FOR_DAMAGE
                ),
            )
        })?;
    super::marks::mark("trees compared");
    // the result of a merge (a fast-forward moves to a commit as it is, like a switch)
    if auto_merge.is_some()
        && let Some(refusal) = super::merge_compute::case_clash(repo, worked, &changes)?
    {
        return Err(refusal.into_error(operation));
    }
    super::marks::mark("capitals compared");
    land_changes(
        git,
        location,
        repo,
        &changes,
        stages,
        auto_merge,
        note,
        question,
        operation,
        wording,
        asks,
        nothing_staged,
        progress,
        cancel,
    )
}

/// The index as a move that settles unmerged paths is to see it: `path` (unmerged now) holds what the working folder has, as an
/// ordinary entry, or nothing when the file is not there. The move then replaces or removes that file like any other tracked
/// file, and nothing has been deleted before the proof of the whole move.
///
/// `names`: a file is hashed before its object is written ([`enter_as_git_add`]). `may_be_large`: a file of which a version is a
/// Git LFS pointer is taken over as one. Each version is read for that, so it is not asked where the attributes say no. `stored`:
/// what the file holds, when that was looked up already ([`super::takeover`]).
pub(super) fn adopt_working_file(
    txn: &mut IndexTxn,
    workdir: &std::path::Path,
    path: &str,
    may_be_large: bool,
    stored: Option<&Stored>,
    names: Option<&ConversionNames>,
    reading: &crate::lfs::store::Reading,
) -> Result<()> {
    let file = workdir.join(path);
    let of_lfs = (may_be_large && super::lfs_conflict::names_a_pointer(&txn.repo, &txn.index, path))
        .then(|| super::lfs_conflict::Known::of(&txn.repo, &txn.index, path));
    let _ = txn.index.conflict_remove(std::path::Path::new(path));
    let _ = txn.index.remove(std::path::Path::new(path), 0);
    if stored.is_some_and(|stored| enter(txn, path, stored)) {
        return Ok(());
    }
    match std::fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() && of_lfs.is_some() => {
            let known = of_lfs.as_ref().expect("just asked");
            let entered = super::lfs_conflict::enter(txn, &file, path, &meta, known, reading);
            reading.check()?;
            entered.map_err(|why| git_error(format!("fatal: {path} cannot be read ({why})"), 128))?;
        }
        Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {
            let entered = names.is_some_and(|names| enter_as_git_add(txn, names, workdir, path, reading.cancel()));
            reading.check()?;
            if !entered {
                let _ = txn.index.add_path(std::path::Path::new(path));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Enters the working file at `path` as `git add` does: its content is hashed first, and an object that is there already gets a
/// new time and is not written again (`an_abort_makes_what_a_file_in_conflict_holds_young_as_git_add_does`). What a merge wrote
/// into a file is there. `add_path` makes a file for the object before it knows the id, and throws it away.
///
/// False, and nothing entered: `add_path` is to do it, and to say what is wrong.
fn enter_as_git_add(
    txn: &mut IndexTxn,
    names: &ConversionNames,
    workdir: &std::path::Path,
    path: &str,
    cancel: &Cancel,
) -> bool {
    names.stored(&txn.repo, &txn.index, workdir, path, cancel).is_some_and(|stored| enter(txn, path, &stored))
}

/// The entry of a file whose content is in the store.
fn stored_entry(settings: Settings, path: &str, (id, meta): &Stored) -> IndexEntry {
    let mut entry = stat_entry(meta, *id);
    let mode = if file_is_executable(meta) { 0o100755 } else { 0o100644 };
    entry.mode = crate::file_mode::staged(settings, None, mode);
    entry.path = path.as_bytes().to_vec();
    entry
}

fn enter(txn: &mut IndexTxn, path: &str, stored: &Stored) -> bool {
    let entry = stored_entry(txn.settings, path, stored);
    // (an index that belongs to a repository opens the object that was just found or written)
    txn.without_repository(|index| index.add(&entry)).is_ok()
}

/// [`adopt_working_file`] for the files whose content is in the store, all of them at once: each single edit moves the end of the
/// list, which is long in a large folder. `files` are in the order of the index.
///
/// False, and nothing changed: [`adopt_working_file`] is to do it, file by file, and to say what is wrong.
pub(super) fn adopt_stored(txn: &mut IndexTxn, files: &[(&str, &Stored)]) -> bool {
    let entries: Vec<IndexEntry> =
        files.iter().map(|(path, stored)| stored_entry(txn.settings, path, stored)).collect();
    let paths: Vec<&[u8]> = files.iter().map(|(path, _)| path.as_bytes()).collect();
    txn.without_repository(|index| index.edit(&paths, &entries)).unwrap_or(false)
}

/// The index as it was read for the question whether anything is staged, with the answer no: the proof of the move is made
/// with the same reading. Where the file is another one once it is locked, the question is asked again.
pub(super) struct NothingStaged {
    seen: SeenIndex,
    /// The tree it was compared with.
    head_tree: Oid,
}

impl NothingStaged {
    /// Or the paths that are staged. `kept`: the index as the write before left it, which saves a reading while the file still
    /// has those bytes.
    pub(super) fn read(
        repo: &Repository,
        head_tree: Oid,
        operation: &str,
        kept: Option<SeenIndex>,
    ) -> Result<std::result::Result<NothingStaged, Vec<String>>> {
        super::marks::mark("merge asked for");
        let mut seen = match kept.filter(|kept| kept.is_still_there(repo)) {
            Some(kept) => kept,
            None => SeenIndex::read(repo, operation)?,
        };
        // (comparing `head_tree` with each entry takes longer than proving the trees, which saving the index needs anyway)
        let staged = match seen.is_known_as(repo, head_tree).map_err(|e| super::fatal(&e))? {
            true => Vec::new(),
            false => staged_in(repo, seen.index(), head_tree)?,
        };
        super::marks::mark("nothing is staged");
        Ok(if staged.is_empty() { Ok(NothingStaged { seen, head_tree }) } else { Err(staged) })
    }
}

/// The words of Git's merge for the staged `paths`, without its last line ([`merge_failed`]).
fn staged_before_the_merge(paths: &[String]) -> anyhow::Error {
    let list: String = paths.iter().map(|path| format!("  {path}\n")).collect();
    let text =
        format!("error: Your local changes to the following files would be overwritten by merge:\n{}", list.trim_end());
    git_error(text, 2)
}

/// The words of Git's sequencer for staged changes.
pub(super) fn staged_changes_in_the_way() -> anyhow::Error {
    git_error(
        "error: your local changes would be overwritten by cherry-pick.\nhint: commit your changes or stash them to proceed.",
        128,
    )
}

/// [`land`] for the changes given. With `asks` it may end with the list of large files that are not here, before any change
/// and before the hook is asked ([`bring::ends_with_a_list`]). With `auto_merge` the `question` is about that one, and is done here.
#[allow(clippy::too_many_arguments)]
pub(super) fn land_changes(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Rc<Repository>,
    changes: &[Change],
    stages: &[&MergedEntry],
    auto_merge: Option<Oid>,
    mut note: Option<&mut Pending>,
    mut question: Option<&mut Question<'_>>,
    operation: &str,
    wording: Wording,
    asks: bring::Asks<'_>,
    nothing_staged: Option<NothingStaged>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Landed> {
    let request =
        MoveRequest { git, location, operation, wording, changes, reading: crate::lfs::store::Reading::new(cancel) };
    // Git's merge writes `AUTO_MERGE` before it looks at the files, but leaves none behind when an untracked file is in
    // the way; a refusal for changes to tracked files leaves it (a cherry-pick leaves none). Its tree is not Git's there
    // (Git's holds the person's changed files, with nothing that the merge adds): nothing reads it, and the twin tests
    // compare only that it exists
    let git_dir = repo.path().to_path_buf();
    let proved = |result: Result<worktree_writer::Token>,
                  question: &mut Option<&mut Question<'_>>|
     -> Result<worktree_writer::Token> {
        if let (Err(error), Some(tree)) = (&result, auto_merge)
            && operation == "merge"
            && error.to_string().starts_with("error: Your local changes to the following files would be overwritten")
            && git_brings_back_its_stash(git, repo, operation)
            && question.as_mut().is_none_or(|question| question.ask().is_ok())
        {
            let _ = write_state_file(&git_dir, "AUTO_MERGE", format!("{tree}\n").as_bytes());
            if let Some(question) = question {
                question.done();
            }
        }
        result
    };
    let compared_with = nothing_staged.as_ref().map(|nothing| nothing.head_tree);
    // (not in a sparse checkout, as in a switch)
    let (first, seen) = match sparse_move::is_on(repo, operation)? {
        true => (None, nothing_staged.map(|nothing| nothing.seen)),
        false => {
            let seen = match nothing_staged {
                Some(nothing) => nothing.seen,
                None => SeenIndex::read(repo, operation)?,
            };
            let proof = || worktree_guard::prove_move(&request, repo, seen.index());
            let first = proved(bring::asked(&request.reading, asks, proof), &mut question)?;
            super::marks::mark("move proved");
            (Some(first), Some(seen))
        }
    };
    cancel.check()?;
    // (before the index is locked: the hook may look at it)
    if let Some(question) = question.as_mut() {
        question.ask()?;
    }
    let mut txn = IndexTxn::begin_in(repo, operation, seen)?;
    if let Some(head_tree) = compared_with
        && !txn.is_as_seen()
    {
        let staged = staged_in(&txn.repo, &txn.index, head_tree)?;
        if !staged.is_empty() {
            return Err(if operation == "merge" {
                staged_before_the_merge(&staged)
            } else {
                staged_changes_in_the_way()
            });
        }
    }
    let conflicts = Conflicts::at(stages.iter().map(|entry| &entry.path[..]));
    let border = Border::plan(&txn, changes, &conflicts, operation)?;
    // (before the proof, which may end with a list of files to download: nothing is asked for when this refuses)
    if let Some(border) = &border {
        border.refuse_conflicts_without_a_file(&txn, operation)?;
    }
    let token = match first.filter(|first| border.is_none() && first.still_valid(&txn.index)) {
        Some(first) => first,
        None => {
            let proof = || worktree_guard::prove_move_across(&request, &txn.repo, &txn.index, border.as_ref());
            proved(bring::asked(&request.reading, asks.filter(|_| border.is_some()), proof), &mut question)?
        }
    };
    let can_cancel = token.can_cancel();
    let files_done = |done: usize, total: usize| {
        if let Some(report) = progress {
            report(Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                can_cancel,
                is_remote: false,
                detail: None,
            });
        }
    };
    // The racily clean entries are compared with their files where Git compares them. A merge and a fast-forward refresh
    // the index before they move files and take an entry found clean there, by the attributes the files were written
    // with, as up to date from then on. A cherry-pick (and its abort) compares them when it writes the index, by the
    // attributes that are there then: a file whose line ends no rule explains any more shows as changed, in Git too.
    let compared_first = operation == "merge";
    if compared_first {
        txn.leaving(&token.paths());
    }
    if compared_first && let Err(error) = super::staging::smudge_racy_entries(&mut txn, git, operation) {
        let cause = error.message();
        return Err(git_error(
            format!("fatal: the index could not be compared with the files ({cause}); nothing was changed"),
            128,
        ));
    }
    let applied = match txn.move_files(token, progress.map(|_| &files_done as &dyn Fn(usize, usize))) {
        Ok(applied) => applied,
        Err(stopped) => {
            return Err(if stopped.changed {
                super::partial_error(
                    operation,
                    format!(
                        "Some files were written, but the branch and the saved index were not changed. Cause: {}. \
                         Fix that and try again.",
                        stopped.cause
                    ),
                )
            } else {
                stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128))
            });
        }
    };
    // the files the write made are up to date, as Git marks them (a converted one keeps its size)
    txn.mark_fresh(applied.written.iter().cloned());
    if let Some(border) = &border {
        border.settle(&mut txn).map_err(|error| {
            super::partial_error(
                operation,
                format!("The files were written, but the index could not be changed ({}). Try again.", error.message()),
            )
        })?;
    }
    // (no look at the object of each stage: they are the merge's own, and Git does not ask for them either)
    let paths = stage_paths(stages)?;
    txn.without_repository(|index| set_stages(index, stages, &paths)).map_err(|e| super::fatal(&e))?;
    // `AUTO_MERGE` is there before the index is saved, as Git has it
    if let Some(tree) = auto_merge {
        // (a cherry-pick without a conflict leaves them, as Git does)
        if operation == "merge" || !stages.is_empty() {
            super::state_files::forget_labels(&git_dir);
        }
        write_state_file(&git_dir, "AUTO_MERGE", format!("{tree}\n").as_bytes()).map_err(|error| {
            super::partial_error(
                operation,
                format!(
                    "The files were written, but what is staged could not be saved ({}). Try again.",
                    super::why(&error)
                ),
            )
        })?;
        if let Some(question) = question {
            question.done();
        }
    }
    let compared = if compared_first { Ok(()) } else { super::staging::smudge_racy_entries(&mut txn, git, operation) };
    // what a merge that is stopped from here on is known by, until `MERGE_HEAD` is there
    if let Some(note) = note.as_deref_mut()
        && let Err(error) = note.write(&txn.repo, &txn.index)
    {
        return Err(super::partial_error(
            operation,
            format!("The files were written, but what is staged could not be saved ({error}). Try again."),
        ));
    }
    // (one that asks whether anything is staged may be one of several)
    let save = |txn: IndexTxn| match compared_with {
        Some(_) => txn.commit_and_keep(),
        None => txn.commit_if_changed().map(|rewritten| (rewritten, None)),
    };
    let (rewritten, kept) = match compared.and_then(|()| save(txn)) {
        Ok(saved) => saved,
        Err(error) => {
            if let Some(note) = note {
                note.done();
            }
            return Err(super::partial_error(
                operation,
                format!("The files were written, but the index could not be saved ({}). Try again.", error.message()),
            ));
        }
    };
    worktree_writer::forget_record(&git_dir);
    let mut notices = applied.notices;
    notices.extend(request.reading.of_the_download());
    Ok(Landed { rewritten, notices, kept })
}

/// Whether a merge refused for local changes leaves `AUTO_MERGE`, as `git merge` does. Two cases are recognised in
/// which it leaves none: a changed file committed with CRLF under a rule that stores LF (test
/// `a_file_committed_with_crlf_under_a_text_rule_leaves_no_auto_merge_when_it_stops_the_merge`), and an index that
/// makes another tree than HEAD's with nothing staged, as with mode 100664 from an early Git, where `git merge` even
/// loses the person's change (test
/// `a_refused_merge_keeps_an_unstaged_change_that_git_loses_over_the_modes_of_an_early_git`). What cannot be read here
/// counts as put back.
fn git_brings_back_its_stash(git: &Git, repo: &Repository, operation: &str) -> bool {
    use crate::native_patch::convert::Converter;
    let stuck = || -> Result<bool> {
        // (the move may be under way: the repository keeps the index it has)
        let mut index = super::index_on_disk(repo)?;
        // (Git writes the index as a tree for its stash too; the folders the index remembers are taken as they are)
        let head = repo.head()?.peel_to_tree()?;
        if let Ok(staged) = super::index_tree::write(repo, &mut index, false)
            && staged != head.id()
            && staged_in(repo, &index, head.id())?.is_empty()
        {
            return Ok(true);
        }
        let diff = repo.diff_index_to_workdir(Some(&index), None)?;
        let converter = Converter::from_config(&repo.config()?.snapshot()?).map_err(anyhow::Error::msg)?;
        let rules =
            guards::FilterCheck::new(git, repo, operation, crate::native_patch::attributes::ReadOrder::FileThenIndex)?;
        let view = guards::IndexView::new(repo, &index);
        for delta in diff.deltas() {
            let old = delta.old_file();
            let Some(path) = old.path_bytes().and_then(|path| std::str::from_utf8(path).ok()) else { continue };
            let Ok(blob) = repo.find_blob(old.id()) else { continue };
            // (an automatic conversion leaves a text alone that has CRLF in the index already)
            if blob.content().windows(2).any(|pair| pair == b"\r\n")
                && let Ok(resolved) = rules.resolve(path, &view)
                && let Ok(plan) = converter.plan(&resolved)
                && plan.lines.is_some_and(|lines| !lines.only_text)
            {
                return Ok(true);
            }
        }
        Ok(false)
    };
    !stuck().unwrap_or(false)
}

/// The path of each stage, as this system names it.
pub(crate) fn stage_paths(stages: &[&MergedEntry]) -> Result<Vec<std::path::PathBuf>> {
    let path = |entry: &&MergedEntry| {
        crate::paths::from_bytes(&entry.path).ok_or_else(|| {
            git_error(
                format!("fatal: {} is not a name a file can have here", String::from_utf8_lossy(&entry.path)),
                128,
            )
        })
    };
    stages.iter().map(path).collect()
}

/// The conflicted paths hold stages 1 to 3 and no stage 0.
pub(crate) fn set_stages(
    index: &mut Index,
    stages: &[&MergedEntry],
    paths: &[std::path::PathBuf],
) -> std::result::Result<(), git2::Error> {
    let mut done: BTreeSet<&[u8]> = BTreeSet::new();
    for (entry, path) in stages.iter().zip(paths) {
        if done.insert(&entry.path) {
            let _ = index.conflict_remove(path);
            let _ = index.remove(path, 0);
        }
        index.add(&stage_entry(entry))?;
    }
    Ok(())
}

pub(crate) fn write_state_file(git_dir: &std::path::Path, name: &str, bytes: &[u8]) -> Result<()> {
    let failed = |e: std::io::Error| io_failure(&format!("cannot write {name}"), &e);
    // An editor or a hook may hold this one open, and nothing depends on it: written in its place, as Git does.
    if name == "COMMIT_EDITMSG" {
        return crate::written::write(git_dir.join(name), bytes).map_err(failed);
    }
    // The others are never there empty or cut off, which Git reads as damage or as another state.
    // (`MERGE_*` are not flushed here: `interrupted_merge` does it before it takes the note of a merge away)
    let flushed = matches!(name, "ORIG_HEAD" | "AUTO_MERGE").then_some(super::flush::Own::PseudoReference);
    let write = || super::lock_file::write_whole(&git_dir.join(name), bytes, flushed);
    // (in a shared repository, too, these are its owner's, as with Git)
    if matches!(name, "MERGE_HEAD" | "MERGE_MODE") { super::sharing::as_umask(write) } else { write() }.map_err(failed)
}

/// The message of a merge, which Git does not share, while it shares that of a cherry-pick.
pub(crate) fn write_merge_message(git_dir: &std::path::Path, bytes: &[u8]) -> Result<()> {
    super::sharing::as_umask(|| write_state_file(git_dir, "MERGE_MSG", bytes))
}

/// The message a failed move gets when it is the merge's: `Merge with strategy ort failed.`, exit 2 as Git's.
fn merge_failed(error: anyhow::Error) -> anyhow::Error {
    if says_all(&error) || bring::ends_with_a_list(&error) {
        return error;
    }
    git_error(format!("{}\nMerge with strategy ort failed.", error.to_string().trim_end()), 2)
}

/// `git merge --ff --no-edit -- <name>` (`merge_state::name_of_branch`) into the checked-out `branch` at `expected_head`.
pub fn merge_branch<'a>(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    source: impl Into<MergeSource<'a>>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<()> {
    merge_branch_with_notices(git, location, branch, expected_head, source, progress, cancel).map(|_| ())
}

/// [`merge_branch_in_round`], where a large file that is missing is refused.
pub fn merge_branch_with_notices<'a>(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    source: impl Into<MergeSource<'a>>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    merge_branch_in_round(git, location, branch, expected_head, source.into(), progress, cancel, bring::Round::ONLY)
}

/// [`merge_branch`], with the notices of the files that could not be handled and were left as they are (Git prints a
/// warning for each and goes on). A merge that stops says them at the end of its error. One run of [`bring::rounds`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn merge_branch_in_round(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    source: MergeSource<'_>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    // what `ORIG_HEAD` held before the merge wrote it: a merge this engine declines by name has changed nothing, so the
    // file goes back to it (Git's own refusals leave it written, as they do here)
    let mut saved: Option<Option<Vec<u8>>> = None;
    let result = merge_branch_run(git, location, branch, expected_head, source, progress, cancel, round, &mut saved)
        .map_err(|error| super::declined::in_words(error, super::declined::MERGE));
    if let (Err(error), Some(old)) = (&result, saved)
        && (error.downcast_ref::<crate::Unsupported>().is_some() || bring::ends_with_a_list(error))
        && let Ok(repo) = Repository::open(&location.git_directory)
    {
        let file = repo.path().join("ORIG_HEAD");
        match old {
            Some(bytes) => {
                let _ = write_state_file(repo.path(), "ORIG_HEAD", &bytes);
            }
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn merge_branch_run(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    source: MergeSource<'_>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
    saved: &mut Option<Option<Vec<u8>>>,
) -> Result<Vec<String>> {
    const OP: &str = "merge";
    crate::parse::ensure_object_id(expected_head)?;
    cancel.check()?;
    let repo = super::declined::before_any_change(super::open_for_write(git, location, OP))?;
    let expected = super::format_of(&repo)?.parse(expected_head).map_err(|e| super::fatal(&e))?;
    super::interrupted_merge::before_write(&repo, OP)?;
    super::stopped_switch::before_write(git, &repo, cancel)?;
    rewrite::verify_checkout(&repo, branch, expected)?;
    merge_state::refuse_settings_of_every_merge(&repo, OP, Some(branch))?;
    guards::refuse_valueless(&repo.config()?, OP, &["merge.ff", "commit.cleanup", "merge.stat", "merge.renamelimit"])?;
    // Git reads the cleanup mode first, whatever the merge turns out to be (a fast-forward and "Already up to date." too)
    super::commit::check_cleanup_value(&config_value::as_they_are(&repo)?)?;
    // so it does an unknown `diff.algorithm`
    if let Err(refusal) = super::merge_compute::Algorithm::of_merges(&repo.config()?) {
        return Err(refusal.into_error(OP));
    }
    let their_ref = match source {
        MergeSource::Branch(name) => format!("refs/heads/{name}"),
        MergeSource::RemoteTracking { reference, .. } => reference.to_string(),
    };
    // (before anything is written: `ORIG_HEAD` is a name Git would look up)
    let their_name = match source {
        MergeSource::Branch(name) => merge_state::name_of_branch(&repo, name),
        MergeSource::RemoteTracking { reference, .. } => merge_state::name_of_tracked(&repo, reference),
    };
    let theirs = repo
        .refname_to_id(&their_ref)
        .ok()
        .and_then(|id| repo.find_commit(id).ok().map(|c| c.id()))
        .ok_or_else(|| git_error(format!("merge: {their_name} - not something we can merge"), 1))?;
    if let MergeSource::RemoteTracking { expected, .. } = source
        && super::format_of(&repo)?.parse(expected).map_err(|e| super::fatal(&e))? != theirs
    {
        let text = format!("{their_name} has changed since you looked at it; nothing was changed");
        return Err(git_error(text, 1));
    }
    let kind = merge_state::Merged::of_reference(&their_ref);
    let head_id = expected;
    if leads_to(&repo, head_id, theirs, cancel)? {
        // "Already up to date.": Git still leaves ORIG_HEAD at HEAD
        let mut hooks = HookSet::locate(git, &repo, OP)?;
        hooks.ensure_runnable(OP, &["reference-transaction"])?;
        let ids = super::format_of(&repo)?;
        write_orig_head(&repo, head_id, &mut hooks, cancel)?;
        super::hooks::forget_auto_merge(repo.path(), ids, &mut hooks, cancel)?;
        return Ok(Vec::new());
    }
    refuse_autostash(&repo, head_id, OP)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;
    // (who commits and how it is signed Git reads before the first hook, that for ORIG_HEAD: tests/native_settings_one_state.rs)
    let config = config_value::as_they_are(&repo)?;
    let who = identity::reflog_committer(git, &config, None)?;
    let head_commit = repo.find_commit(head_id).map_err(|e| super::fatal(&e))?;
    let head_tree = head_commit.tree_id();

    // Large files come from the remote of what is merged, which is asked about the branch as it has it.
    let (remote_name, on_server) = match source {
        MergeSource::Branch(_) => (None, their_ref.clone()),
        MergeSource::RemoteTracking { reference, .. } => {
            let owner = repo.branch_remote_name(reference).ok().and_then(|name| name.as_str().ok().map(String::from));
            // (the name it has there is the branch's own setting: a fetch rule may keep it under another one here)
            let there = crate::native_picks::first_merge(&config, branch)
                .or_else(|| {
                    let rest = reference.strip_prefix(&format!("refs/remotes/{}/", owner.as_deref()?))?;
                    Some(format!("refs/heads/{rest}"))
                })
                .unwrap_or_else(|| their_ref.clone());
            (owner, there)
        }
    };
    let remote = match (source, remote_name.as_deref()) {
        (MergeSource::Branch(name), _) => bring::Remote::OfBranch(&config, name),
        (_, Some(owner)) => bring::Remote::Named(owner),
        (_, None) => bring::Remote::OfBranch(&config, branch),
    };
    let from = bring::From { commit: theirs, reference: Some(&on_server), remote, stays: bring::NOTHING };
    let asks = Some((&from, round));
    if leads_to(&repo, theirs, head_id, cancel)? {
        *saved = Some(std::fs::read(repo.path().join("ORIG_HEAD")).ok());
        return fast_forward(
            git,
            location,
            &repo,
            &mut hooks,
            branch,
            head_id,
            theirs,
            &their_name,
            &who,
            asks,
            progress,
            cancel,
        );
    }
    merge_state::refuse_message_settings(&repo, OP)?;
    let listed = merge_state::merged_commits_listed(&repo, OP)?;
    // ORIG_HEAD is there before anything else is checked, and stays when the merge is refused
    *saved = Some(std::fs::read(repo.path().join("ORIG_HEAD")).ok());
    write_orig_head(&repo, head_id, &mut hooks, cancel)?;
    // Git asks for the committer's identity (strictly) before it merges anything ("We are going to make a new commit"), so a
    // missing identity or a date this engine cannot read stops the merge here, with the files and the index untouched (ORIG_HEAD
    // stays, as Git leaves it; a decline by name puts it back, see `merge_branch`). Both signatures are made now, date included.
    let (committer, author) = {
        let committer =
            identity::signature(git, Role::Committer, &identity::resolve(git, &config, None, Role::Committer)?)?;
        let author = identity::signature(git, Role::Author, &identity::resolve(git, &config, None, Role::Author)?)?;
        (committer, author)
    };
    let _keeping = kept_trees::keep(&repo);
    // a true merge needs the index to be HEAD's (Git: "Your local changes ... would be overwritten by merge")
    let nothing_staged = NothingStaged::read(&repo, head_tree, OP, None)?;
    if let Err(staged) = &nothing_staged {
        // Git has written AUTO_MERGE (the tree the merge made) by the time it finds the staged changes in the way; its
        // tree there is not the engine's (see `land_changes`), only that the file is there is the same
        if git_brings_back_its_stash(git, &repo, OP)
            && let batch = super::flush::batch(&repo)
            && let Ok(Ok(computed)) = compute_unless(&repo, head_id, theirs, cancel)
        {
            let labels = Labels::for_merge(&their_name, computed.bases.first().copied(), computed.bases.len() > 1, 7);
            if let Ok(worked) = worked_tree(&repo, &computed, &labels, merge_state::conflict_style(&repo), OP)
                && batch.finish().is_ok()
            {
                let _ = RefTransaction::creation(worked.tree, "AUTO_MERGE").around(&mut hooks, cancel, || {
                    write_state_file(repo.path(), "AUTO_MERGE", format!("{}\n", worked.tree).as_bytes())
                });
            }
        }
        // Git restores HEAD before it gives up, which writes an entry of HEAD's reflog from HEAD to itself
        if let Ok(lock) = HeadLock::take(&repo, OP) {
            lock.append_log(&super::head::LogEntry {
                old: head_id,
                new: head_id,
                who: &who,
                message: &format!("merge {their_name}: updating HEAD"),
            });
        }
        return Err(merge_failed(staged_before_the_merge(staged)));
    }
    // (what the merge makes is on the disk before the note, the index or a state file names it)
    let batch = super::flush::batch(&repo);
    let computed = match compute_unless(&repo, head_id, theirs, cancel)? {
        Ok(computed) => computed,
        Err(refusal) if refusal.reason == "unrelated" => {
            return Err(git_error("fatal: refusing to merge unrelated histories", 128));
        }
        Err(refusal) => return Err(refusal.into_error(OP)),
    };
    super::marks::mark("merge computed");
    let rerere = if computed.is_clean() { None } else { Some(merge_state::conflict_settings(&repo, OP)?) };
    let style = merge_state::conflict_style(&repo);
    let several = computed.bases.len() > 1;
    let base_short = computed.bases.first().copied();
    let labels = Labels::for_merge(&their_name, base_short, several, 7);
    let worked = worked_tree(&repo, &computed, &labels, style, OP)?;
    super::marks::mark("merged tree written");
    batch.finish()?;
    let stages: Vec<&MergedEntry> = worked.stages.iter().collect();
    cancel.check()?;
    if !computed.is_clean() {
        // what records the conflict, asked for before a file is written
        super::state_files_free(
            repo.path(),
            OP,
            &["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "ORIG_HEAD", "AUTO_MERGE"],
        )?;
    }
    let comment = merge_state::comment_character(&repo);
    let message = merge_state::merge_title(kind, &their_name, Some(branch))
        + &merge_state::merged_commits(&repo, OP, (kind, &their_name), [head_id, theirs], listed)?;
    let message = if computed.is_clean() {
        message
    } else {
        // (the commit that ends the merge cuts the message there when it is edited)
        let is_cut = config.get_string("commit.cleanup").is_ok_and(|it| it == "scissors");
        merge_state::conflicts_hint(&complete_line(&message), &worked.conflicted, comment, is_cut)
    };
    // (a merge that stops at a conflict signs nothing: the commit that ends it does)
    let signer = if computed.is_clean() { Signer::of_settings(git, &repo, &config, OP)? } else { None };
    let mut note = Pending::new(
        &repo,
        Plan {
            source: match source {
                MergeSource::Branch(name) => name.to_string(),
                MergeSource::RemoteTracking { .. } => their_name.clone(),
            },
            head: head_id,
            theirs,
            tree: worked.tree,
            conflicted: worked.conflicted.clone(),
            message: if computed.is_clean() { complete_line(&message).into() } else { message.clone().into_bytes() },
        },
    )?;
    let mut question = Question::new(&mut hooks, RefTransaction::creation(worked.tree, "AUTO_MERGE"), cancel);
    let landed = land(
        git,
        location,
        &repo,
        head_tree,
        worked.tree,
        &stages,
        Some(worked.tree),
        Some(&mut note),
        Some(&mut question),
        OP,
        MERGE_WORDING,
        asks,
        nothing_staged.ok(),
        progress,
        cancel,
    )
    .map_err(merge_failed)?;
    drop(question);
    let step = |name: &str| super::failpoint(name).map_err(|e| io_failure("the merge was stopped", &e));
    step("merge:index-saved")?;
    if landed.rewritten {
        let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, cancel);
    }
    if let Some(rerere) = rerere {
        let mut notices = landed.notices;
        notices.extend(rerere.is_left_out(&repo, &worked.conflicted));
        let stopped = merge_state::write_merge_stop(
            &repo,
            &MergeStop { head: head_id, merge_heads: vec![theirs], message, auto_merge: Some(worked.tree) },
        );
        note.settle(repo.path());
        stopped.map_err(|error| {
            let error = staged_only(repo.path(), &error, "Resolve the conflicts and commit it, or abort it");
            with_notices(error, &notices)
        })?;
        let mut lines = worked.report.clone();
        lines.push("Automatic merge failed; fix conflicts and then commit the result.".to_string());
        return Err(with_notices(git_error(lines.join("\n"), 1), &notices));
    }
    let finished = finish_merge(
        git,
        location,
        &repo,
        &mut hooks,
        &mut note,
        branch,
        head_id,
        theirs,
        &their_name,
        (&message, super::commit::cleanup_mode(&config)?),
        worked.tree,
        &who,
        (&author, &committer),
        signer.as_ref(),
        progress,
        cancel,
    );
    note.settle(repo.path());
    let left = finished.map_err(|error| with_notices(error, &landed.notices))?;
    Ok(landed.notices.into_iter().chain(left).collect())
}

/// Whether `merge.autostash` is on and there is something to put aside: a change of a tracked file, staged or not. Without
/// one Git makes no stash and merges as ever.
pub(crate) fn has_to_put_aside(repo: &Repository, head: Oid, operation: &str) -> Result<bool> {
    if config_value::flag(&repo.config()?, "merge.autostash").unsupported(operation)? != Some(true) {
        return Ok(false);
    }
    let head_tree = repo.find_commit(head).map_err(|e| super::fatal(&e))?.tree_id();
    let mut options = git2::DiffOptions::new();
    options.ignore_submodules(true);
    let index = repo.read_index().map_err(|e| super::fatal(&e))?;
    if !staged_in(repo, &index, head_tree)?.is_empty() {
        return Ok(true);
    }
    let diff = repo.diff_index_to_workdir(Some(&index), Some(&mut options)).map_err(|e| super::fatal(&e))?;
    Ok(diff.deltas().len() > 0)
}

fn refuse_autostash(repo: &Repository, head: Oid, operation: &str) -> Result<()> {
    if !has_to_put_aside(repo, head, operation)? {
        return Ok(());
    }
    Err(unsupported_error(
        operation.to_string(),
        "merge.autostash is on, and there are changes that Git would put aside and bring back; nothing was changed"
            .to_string(),
    ))
}

/// The paths where the index file, as it is now, differs from `head_tree`.
pub(super) fn staged_paths(repo: &Repository, head_tree: Oid) -> Result<Vec<String>> {
    let index = repo.read_index().map_err(|e| super::fatal(&e))?;
    staged_in(repo, &index, head_tree)
}

/// [`staged_paths`] of an index that was read already.
pub(super) fn staged_in(repo: &Repository, index: &git2::Index, head_tree: Oid) -> Result<Vec<String>> {
    let tree = repo.find_tree(head_tree).map_err(|e| super::fatal(&e))?;
    let diff = repo.diff_tree_to_index(Some(&tree), Some(index), None).map_err(|e| super::fatal(&e))?;
    // an early Git wrote the mode 100664 into trees, which Git reads as 100644
    let same = |d: &git2::DiffDelta<'_>| {
        let (old, new) = (d.old_file(), d.new_file());
        old.id() == new.id()
            && old.mode() == git2::FileMode::BlobGroupWritable
            && new.mode() == git2::FileMode::Blob
            && old.path_bytes() == new.path_bytes()
    };
    let mut paths: Vec<String> = diff
        .deltas()
        .filter(|d| !same(d))
        .filter_map(|d| d.new_file().path().or_else(|| d.old_file().path()).map(|p| p.to_string_lossy().into_owned()))
        .collect();
    paths.sort();
    Ok(paths)
}

#[allow(clippy::too_many_arguments)]
fn fast_forward(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Rc<Repository>,
    hooks: &mut HookSet,
    branch: &str,
    head_id: Oid,
    theirs: Oid,
    their_name: &str,
    who: &Ident,
    asks: bring::Asks<'_>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    const OP: &str = "merge";
    let head_tree = repo.find_commit(head_id).map_err(|e| super::fatal(&e))?.tree_id();
    let target_tree = repo.find_commit(theirs).map_err(|e| super::fatal(&e))?.tree_id();
    // ORIG_HEAD is there before the files are looked at, and stays when the move is refused
    write_orig_head(repo, head_id, hooks, cancel)?;
    let moved = RefTransaction::head_update(Some(head_id), theirs, &format!("refs/heads/{branch}"));
    let mut question = Question::new(hooks, moved, cancel);
    // "Updating a..b" is Git's standard output; what a refusal says is its standard error alone
    let landed = land(
        git,
        location,
        repo,
        head_tree,
        target_tree,
        &[],
        None,
        None,
        Some(&mut question),
        OP,
        MERGE_WORDING,
        asks,
        None,
        progress,
        cancel,
    )?;
    if landed.rewritten {
        let _ =
            question.hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, cancel);
    }
    move_branch(repo, branch, head_id, theirs, who, &format!("merge {their_name}: Fast-forward"))
        .map_err(|error| {
            not_moved(error, "the files and the index are already those of the other branch. Merge it again to finish")
        })
        .map_err(|error| with_notices(error, &landed.notices))?;
    question.done();
    drop(question);
    let _ = hooks.run("post-merge", &["0".into()], None, &[], Strength::Reports, &Cancel::new());
    let left = clear_merge_files(repo, hooks, cancel)?;
    Ok(landed.notices.into_iter().chain(left).collect())
}

/// What stopped the branch when the files are written already: a lock, whose words are "nothing was changed", or an error that
/// says nothing of the files.
fn not_moved(error: anyhow::Error, state: &str) -> anyhow::Error {
    let Some(held) = super::lock_held(&error) else {
        let why = super::why(&error);
        return super::partial_error("merge", format!("The branch was not moved ({why}); {state}."));
    };
    let detail = format!(
        "Another program is using this repository ({}), so the branch was not moved; {state}. {}",
        held.what(),
        held.advice()
    );
    super::partial_error("merge", detail)
}

/// A merge that stops when its files are written and staged already: is it in progress (`MERGE_HEAD`), so that the commit
/// the person makes joins both branches? `next` says what to do then.
fn staged_only(git_dir: &std::path::Path, error: &anyhow::Error, next: &str) -> anyhow::Error {
    let (why, advice) = match super::lock_held(error) {
        Some(held) => (format!("Another program is using this repository ({})", held.what()), held.advice()),
        None if crate::is_cancelled(error) => ("It was cancelled".to_string(), String::new()),
        None => (error.to_string().trim_end_matches('.').to_string(), String::new()),
    };
    let detail = staged_text(git_dir, &why, &advice, next);
    if crate::is_cancelled(error) && git_dir.join("MERGE_HEAD").exists() {
        let partial = super::PartialWrite::new("merge", &detail);
        return anyhow::Error::new(super::MergeCancelled(partial));
    }
    super::partial_error("merge", detail)
}

fn staged_text(git_dir: &std::path::Path, why: &str, advice: &str, next: &str) -> String {
    let state = if std::fs::metadata(git_dir.join("MERGE_HEAD")).is_ok_and(|meta| meta.len() > 0) {
        format!("The merged files are in place and the merge is in progress. {next}.")
    } else if git_dir.join(super::interrupted_merge::NOTE).exists() {
        "The merged files are in place, but the merge could not be recorded as in progress: a commit made now would not \
         join the two branches. Put right what stands in the way, then continue the interrupted merge."
            .to_string()
    } else {
        "The merged files are in place, but the merge could not be recorded as in progress: a commit made now would not \
         join the two branches. Discard the changes and merge again."
            .to_string()
    };
    format!("{why}. {state} {advice}").trim_end().to_string()
}

/// The merge commit was to be signed and is not made.
fn not_committed(git_dir: &std::path::Path, error: &anyhow::Error) -> anyhow::Error {
    if let Some(not_signed) = error.downcast_ref::<NotSigned>() {
        let why = not_signed.advice.as_deref().unwrap_or("The commit could not be signed, so it was not made.");
        let text = staged_text(git_dir, why.trim_end_matches('.'), "", "Commit it to sign it again, or abort it");
        let said = not_signed.said.trim_end();
        return super::partial_error("merge", format!("{text}\n\n{said}\nfatal: failed to write commit object"));
    }
    if let Some(changed) = error.downcast_ref::<ChangedMeanwhile>()
        && !git_dir.join("MERGE_HEAD").exists()
    {
        return super::partial_error("merge", format!("{changed} The merge was not committed. Look at the changes."));
    }
    staged_only(git_dir, error, "Commit it, or abort it")
}

/// The merge, or the fast-forward of a pull, is over. What is to be said of files that stay, and when the hook keeps
/// `AUTO_MERGE`. (`SQUASH_MSG` stays, as with Git.)
pub(crate) fn clear_merge_files(repo: &Repository, hooks: &mut HookSet, cancel: &Cancel) -> Result<Vec<String>> {
    let left = super::state_files::end_merge(repo.path());
    let kept = super::hooks::end_auto_merge(repo.path(), super::format_of(repo)?, hooks, cancel);
    Ok(left.into_iter().chain(kept).collect())
}

/// HEAD's branch moves from `old` to `new`, with HEAD's own lock held and checked.
pub(super) fn move_branch(
    repo: &Repository,
    branch: &str,
    old: Oid,
    new: Oid,
    who: &Ident,
    reflog: &str,
) -> Result<()> {
    let expected = HeadState::Branch { name: branch.to_string(), target: Some(old) };
    let lock = HeadLock::take(repo, "merge")?;
    lock.verify(&expected)?;
    let name = format!("refs/heads/{branch}");
    identity::update_ref(repo, &name, new, Some(old), who, reflog)
        .map_err(|e| super::commit::ref_error("merge", repo, &name, e))?;
    drop(lock);
    Ok(())
}

/// The merge commit of a clean merge: hooks, the message, the commit and the branch. What is to be said of what stays.
#[allow(clippy::too_many_arguments)]
fn finish_merge(
    _git: &Git,
    _location: &RepositoryLocation,
    repo: &Repository,
    hooks: &mut HookSet,
    note: &mut Pending,
    branch: &str,
    head_id: Oid,
    theirs: Oid,
    their_name: &str,
    (message, mode): (&str, Cleanup),
    tree_id: Oid,
    who: &Ident,
    (author, committer): (&git2::Signature<'_>, &git2::Signature<'_>),
    signer: Option<&Signer>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    let git_dir = repo.path().to_path_buf();
    let environment = super::commit::commit_environment(repo);
    let shown = git_path(repo, "MERGE_MSG");
    // as with Git, a merge that a hook or an empty message stops stays a merge in progress, so the commit
    // the person makes next has both parents
    const NOT_COMMITTING: &str = "Not committing merge; use 'git commit' to complete the merge.";
    let keep_merge = |why: Option<&str>, error: anyhow::Error| -> anyhow::Error {
        let kept = write_state_file(&git_dir, "MERGE_HEAD", format!("{theirs}\n").as_bytes())
            .and_then(|()| write_state_file(&git_dir, "MERGE_MODE", b""))
            .and_then(|()| write_merge_message(&git_dir, complete_line(message).as_bytes()));
        if let Err(failed) = kept {
            return failed;
        }
        let said = match (super::hooks::hook_failed(&error), why) {
            (Some(failed), _) => failed.output.trim_end_matches('\n').to_string(),
            (None, Some(why)) => why.to_string(),
            (None, None) => return error,
        };
        let lead = if said.is_empty() { String::new() } else { format!("{said}\n") };
        git_error(format!("{lead}{NOT_COMMITTING}"), 1)
    };
    let hooked = (|| -> Result<String> {
        hooks.run("pre-merge-commit", &[], None, &environment, Strength::Aborts, cancel)?;
        let step = |name: &str| super::failpoint(name).map_err(|e| io_failure("the merge was stopped", &e));
        step("merge:hooked")?;
        write_state_file(&git_dir, "MERGE_HEAD", format!("{theirs}\n").as_bytes())?;
        step("merge:head")?;
        write_state_file(&git_dir, "MERGE_MODE", b"")?;
        step("merge:mode")?;
        // the hooks are handed the message as Git has it before it adds the last line feed
        write_merge_message(&git_dir, message.trim_end_matches('\n').as_bytes())?;
        step("merge:recorded")?;
        hooks.run(
            "prepare-commit-msg",
            &[shown.clone(), "merge".into()],
            None,
            &environment,
            Strength::Aborts,
            cancel,
        )?;
        hooks.run("commit-msg", std::slice::from_ref(&shown), None, &environment, Strength::Aborts, cancel)?;
        let raw = std::fs::read(git_dir.join("MERGE_MSG")).map_err(|e| io_failure("could not read MERGE_MSG", &e))?;
        let text = super::commit::text_as_recorded(&raw);
        // (what is taken as it is gets no line end either)
        cleaned(repo, &if matches!(mode, Cleanup::Verbatim) { text } else { complete_line(&text) }, mode)
    })();
    let text = match hooked {
        Ok(text) => text,
        Err(error) => {
            if super::hooks::hook_failed(&error).is_some() {
                return Err(keep_merge(None, error));
            }
            // cancelled, or a file that could not be written or read. (Git, interrupted in `pre-merge-commit`, leaves the
            // files staged and no `MERGE_HEAD`)
            if !git_dir.join("MERGE_HEAD").exists() {
                let _ = keep_merge(None, anyhow::anyhow!("the merge is written down"));
            }
            return Err(staged_only(&git_dir, &error, "Commit it, or abort it"));
        }
    };
    if text.trim().is_empty() {
        return Err(keep_merge(Some("error: Empty commit message."), anyhow::anyhow!("empty message")));
    }
    let tree = repo.find_tree(tree_id).map_err(|e| super::fatal(&e))?;
    let parents = [
        repo.find_commit(head_id).map_err(|e| super::fatal(&e))?,
        repo.find_commit(theirs).map_err(|e| super::fatal(&e))?,
    ];
    // while the program waits, `MERGE_HEAD` and the rest are there and the note is too: whatever ends the application, the
    // merge is in progress. Nothing is locked.
    let new = NewCommit {
        author,
        author_is_told: false,
        committer,
        message: &text,
        tree: &tree,
        parents: &[&parents[0], &parents[1]],
    };
    let new_id =
        signing::create_commit(repo, signer, &new, true, Waiting { progress, cancellable_after: false, cancel })
            .map_err(|error| if signer.is_some() { not_committed(&git_dir, &error) } else { error })?;
    let reflog = format!("merge {their_name}: Merge made by the 'ort' strategy.");
    let moved = RefTransaction::head_update(Some(head_id), new_id, &format!("refs/heads/{branch}")).around(
        hooks,
        cancel,
        || move_branch(repo, branch, head_id, new_id, who, &reflog),
    );
    if let Err(error) = moved {
        if super::hooks::hook_failed(&error).is_some() || crate::is_cancelled(&error) {
            return Err(staged_only(&git_dir, &error, "Commit it, or abort it"));
        }
        // Git leaves the merge in progress: a commit made without it would lose the other side
        return Err(not_moved(
            error,
            "the merged files are staged and the merge is in progress. Commit it, or abort it",
        ));
    }
    note.done();
    let _ = subject(&text);
    let _ = hooks.run("post-merge", &["0".into()], None, &[], Strength::Reports, &Cancel::new());
    clear_merge_files(repo, hooks, cancel)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use git2::ObjectType;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    /// `add_path` makes a file in the object folder for a content that is there. Nothing but the time of that folder tells, so the
    /// takeover is asked by itself: an abort writes other objects too.
    #[test]
    fn a_content_that_is_there_needs_no_file_in_the_object_folder() {
        let git = crate::config_context::unit_test_git();
        for (converted, end) in [("false", "\n"), ("true", "\r\n")] {
            let top = std::env::temp_dir().join(format!("sgd-takeover-{}-{converted}", std::process::id()));
            let repo = Rc::new(Repository::init(&top).unwrap());
            repo.config().unwrap().set_str("core.autocrlf", converted).unwrap();
            let there = repo.blob(b"there\n").unwrap();
            let new = crate::object_id::Format::Sha1.hash(ObjectType::Blob, b"new\n").unwrap();
            std::fs::write(top.join("there"), format!("there{end}")).unwrap();
            std::fs::write(top.join("new"), format!("new{end}")).unwrap();
            let mut txn = IndexTxn::begin_in(&repo, "test", None).unwrap();
            let names = ConversionNames::new(&git, &repo, "test").ok();
            let objects = std::fs::File::open(top.join(".git/objects")).unwrap();
            let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            for (name, id, is_touched) in [("there", there, false), ("new", new, true)] {
                objects.set_modified(old).unwrap();
                let reading = crate::lfs::store::Reading::new(&Cancel::new());
                adopt_working_file(&mut txn, &top, name, false, None, names.as_ref(), &reading).unwrap();
                let entry = txn.index.get_path(Path::new(name), 0).expect("an entry");
                assert_eq!((entry.id, entry.mode), (id, 0o100644), "{name}, {converted}");
                assert!(repo.find_blob(id).is_ok(), "{name}, {converted}");
                let now = objects.metadata().unwrap().modified().unwrap();
                assert_eq!(now != old, is_touched, "{name}, {converted}");
            }
            drop(txn);
            std::fs::remove_dir_all(&top).unwrap();
        }
    }
}
