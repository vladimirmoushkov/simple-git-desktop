//! Branch create, delete, rename and switch without a Git program: `git switch --create`, `git branch --delete`,
//! `git branch --move` and `git switch`.
//!
//! The rules shared by all four:
//! - Preflight first, writes after: the name is valid, the branch exists or does not, it is not in use by another
//!   worktree (read from every worktree's own files, so a worktree whose folder is gone still counts), no merge,
//!   rebase, cherry-pick or revert is in progress, nothing is filtered or sparse, hooks that are active can run. A
//!   refusal changes nothing.
//! - Every ref update names the value it replaces (create-only `reference`, a ref deleted only while it still has the
//!   value read, HEAD under its own `HEAD.lock`); a competing writer that got there first makes the call fail without
//!   being overwritten.
//! - Reflog messages are Git's. Identity for them: author/committer variables, `committer.*`, `user.*` (the same
//!   resolution as a commit; with none, libgit2's `unknown`).
//! - No `gc` or maintenance runs afterwards (owner decision 8).
//! - What a write has already changed when it stops is said so ([`PartialWrite`](super::PartialWrite)), never
//!   "nothing was changed".
//!
//! **Create** (`switch --create`): the branch at HEAD, what it follows ([`new_branch`](super::new_branch)), then HEAD
//! on it. On a repository with no commit yet only HEAD moves, as in Git.
//!
//! **Rename (owner decision 7)** never loses the branch: the new name is created first (create-only, with the old
//! reflog copied byte for byte and Git's rename entry added), then `branch.<old>.*` moves to `branch.<new>.*` (the
//! text of the `[branch "<old>"]` sections, as `git config --rename-section` does), then the old name is
//! deleted, and last every worktree that had the old branch checked out gets its HEAD pointed at the new name, as in Git. A
//! failure before the deletion leaves both names, and the error says so. A process that dies between the last two steps leaves
//! a HEAD that leads nowhere; the commits are under the new name. A name that is a folder of the other (`x` to `x/y`) goes
//! through a temporary name. Two names that the disk has one file for (`Topic` and `topic`, `É` and `é`; the disk is
//! asked, see `share_a_name`) are both in `packed-refs` until each HEAD has moved ([`Respelling`]). A rebase or bisect in progress on the old name is refused. Before the first commit only HEAD and the
//! settings move.
//!
//! **Switch** takes `HEAD.lock` first (HEAD must still be what was read), announces the ref updates to
//! `reference-transaction`, takes the index lock, refuses what libgit2's checkout would get wrong
//! ([`checkout_guards`](super::checkout_guards)), runs a safe libgit2 checkout, saves the index, and moves HEAD. A
//! modified file the target changes is Git's "would be overwritten" refusal; modified files it does not touch are
//! carried over. A branch that exists only on one remote is created from it and set to track it (Git's DWIM). The
//! announcements come before the files change, where Git's come after: a hook that refuses (or a cancel) must leave
//! the repository as it was.

use super::checkout_guards::{self, Change};
use super::commit::transaction_line;
use super::config_text;
use super::guards::{self, BranchVerb, UseKind, UsesOf, branch_in_use_error, branch_uses};
use super::head::{HeadLock, LogEntry, now_line};
use super::hooks::{HookSet, RefTransaction, Strength};
use super::identity::{self, Ident};
use super::index_txn::{IndexTxn, SeenIndex};
use super::kept_trees;
use super::lock_owner::SwitchOwner;
use super::marks::mark;
use super::new_branch::{self, Follows};
use super::refs::{self, HeadState, Respelling};
use super::remote_rules::{self, Mapped, Upstreams};
use super::sparse_move::{self, Border, Conflicts, touched};
use super::worktree_guard::{self, MoveRequest, Wording};
use super::worktree_writer;
use crate::ancestry::leads_to;
use crate::errors::{git_error, unsupported_error};
use crate::lfs::bring;
use crate::object_id::{Format, zero_beside};
use crate::ref_store::own_names::OneBranch;
use crate::ref_store::{
    Batch, Pseudo, StagedLog, files, log_file, log_identity, remove_log, remove_pseudo, stash_log, update,
};
use crate::{Cancel, Git, model::RepositoryLocation};
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const BRANCH_HOOKS: [&str; 3] = ["reference-transaction", "post-checkout", "post-index-change"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchDeleted {
    pub name: String,
    /// The commit the branch pointed at ("Deleted branch x (was abc1234)").
    pub tip: String,
}

fn validate(name: &str) -> Result<()> {
    if name.starts_with('-') || !git2::Branch::name_is_valid(name).unwrap_or(false) {
        return Err(git_error(format!("fatal: '{name}' is not a valid branch name"), 128));
    }
    Ok(())
}

fn branch_ref(name: &str) -> String {
    format!("refs/heads/{name}")
}

fn exists(repo: &Repository, name: &str) -> bool {
    let full = branch_ref(name);
    // (a file that another program holds, or that is damaged, is a branch's file as well: nothing is written over it)
    // (a disk of a Mac has one file for both spellings of an accent, so the new branch would hide a packed one)
    repo.find_reference(&full).is_ok()
        || (!crate::ref_store::has_tables(repo.commondir()) && repo.commondir().join(&full).is_file())
        || crate::ref_store::stored_alike(repo.commondir(), &full).is_ok_and(|names| !names.is_empty())
}

/// Refuses the new branch `name` where the disk would give it the place of another one that is only packed (`Topic` for `topic`):
/// its file would answer for both. `renamed`: the branch that gets this name, and is no other one.
fn refuse_the_place_of_another(repo: &Repository, name: &str, renamed: Option<&str>) -> Result<()> {
    let there = refs::packed_in_place_of(repo, &branch_ref(name))?;
    match there.iter().find(|stored| renamed.is_none_or(|old| **stored != branch_ref(old))) {
        Some(stored) => Err(refs::has_the_place(stored.strip_prefix("refs/heads/").unwrap_or(stored), name, 128)),
        None => Ok(()),
    }
}

fn committer(git: &Git, repo: &Repository) -> Result<Ident> {
    let config = crate::config_value::as_they_are(repo)?;
    identity::reflog_committer(git, &config, None)
}

/// Git shows the old value of a symbolic-ref update as zeros, whatever HEAD pointed at.
fn symbolic_line(ids: Format, new_branch: &str) -> Vec<u8> {
    format!("{} ref:refs/heads/{new_branch} HEAD\n", ids.zero_hex()).into_bytes()
}

/// What Git clears after it moves HEAD, or puts the files back to it for a stash: the message and mode of a merge that was
/// never committed, a squash message, the recorded resolutions' pointer, the names of a stop and the `AUTO_MERGE` tree.
/// `ORIG_HEAD`, `FETCH_HEAD` and `COMMIT_EDITMSG` stay. A merge, cherry-pick or revert in progress has already stopped the
/// move.
pub(crate) fn clear_branch_state(git_dir: &Path) {
    for name in ["MERGE_MSG", "MERGE_MODE", "MERGE_RR", "MERGE_LABELS", "SQUASH_MSG"] {
        let _ = std::fs::remove_file(git_dir.join(name));
    }
    remove_pseudo(git_dir, Pseudo::AutoMerge);
}

/// What a person is told about finishing a switch that stopped: the files that were written already show as changes,
/// so the app asks about them first.
const FINISH: &str = "The files already written show as changes, so the dialog about uncommitted changes opens when \
you switch again: choose \"Bring changes\" there to finish.";

/// What Git says when it moves an autostash of a merge to the stash list.
const AUTOSTASH_NOTICE: &str = "Autostash exists; creating a new stash entry. Your changes are safe in the stash. \
You can run \"git stash pop\" or \"git stash drop\" at any time.";

/// `clear_branch_state`, and what else Git does then: a `MERGE_AUTOSTASH` (the stash a merge with
/// `--autostash` made and could not apply again) goes into the stash list as `autostash`, as `git stash store` does,
/// instead of staying for the next commit to apply to the wrong branch. The sentences Git prints are returned.
pub(super) fn leave_branch_state(git: &Git, repo: &Repository, hooks: &mut HookSet, cancel: &Cancel) -> Vec<String> {
    clear_branch_state(repo.path());
    let file = repo.path().join("MERGE_AUTOSTASH");
    let Some(id) = std::fs::read_to_string(&file).ok().and_then(|text| Format::of(repo).ok()?.parse(text.trim()).ok())
    else {
        return Vec::new();
    };
    // the stash commit must be there; what is not one is left as it is
    if repo.find_commit(id).is_err() {
        return Vec::new();
    }
    let Ok(who) = committer(git, repo) else { return Vec::new() };
    // (a list that cannot be read is not an empty one)
    let Ok(current) = crate::network_current::id_of(repo, "refs/stash") else { return Vec::new() };
    // as `git stash store`: with a log line whatever `core.logAllRefUpdates` says, and shared by all worktrees
    let Ok(who) = git2::Signature::now(&who.name, &who.email) else { return Vec::new() };
    // (a hook that says no keeps it where it is)
    let asked = (hooks, cancel);
    if stash_log::store_entry(repo.commondir(), current, id, &log_identity(&who), "autostash", asked).is_err() {
        return Vec::new();
    }
    let _ = std::fs::remove_file(&file);
    vec![AUTOSTASH_NOTICE.to_string()]
}

// ------------------------------------------------------------------------------------------ reference-transaction

/// `preparing` and `prepared` for one ref update, with the same lines in both (see [`RefTransaction`]). A hook that
/// refuses stops the operation (and gets `aborted`).
pub(super) fn prepared(hooks: &mut HookSet, line: &[u8], cancel: &Cancel) -> Result<()> {
    RefTransaction::new(line.to_vec()).prepare(hooks, cancel)
}

/// `committed` or `aborted`; these only report.
pub(super) fn ended(hooks: &mut HookSet, state: &str, line: &[u8]) {
    RefTransaction::new(line.to_vec()).ended(hooks, state);
}

fn all_ended(hooks: &mut HookSet, state: &str, lines: &[Vec<u8>]) {
    for line in lines {
        ended(hooks, state, line);
    }
}

/// `prepared` for every line in turn; when one refuses, the ones before it are `aborted` too.
fn prepared_all(hooks: &mut HookSet, lines: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    for (at, line) in lines.iter().enumerate() {
        if let Err(error) = prepared(hooks, line, cancel) {
            all_ended(hooks, "aborted", &lines[..at]);
            return Err(error);
        }
    }
    Ok(())
}

/// Creates `target` at `tip` when it does not exist, announcing it to `reference-transaction`.
fn make_ref(
    repo: &Repository,
    hooks: &mut HookSet,
    target: &str,
    tip: Oid,
    who: &Ident,
    message: &str,
    cancel: &Cancel,
) -> Result<()> {
    let line = transaction_line(Format::of_id(tip), None, Some(tip), target);
    prepared(hooks, &line, cancel)?;
    if let Err(error) = update(repo, &Batch::new("create a branch", who, message).set(target, tip, None)) {
        ended(hooks, "aborted", &line);
        return Err(error);
    }
    ended(hooks, "committed", &line);
    Ok(())
}

/// Creates the new name of a rename. Git (2.56.1) does not announce it to `reference-transaction`: a rename tells the hook
/// of the old name going away (with the id it had) and, for each HEAD that follows, of the symbolic ref moving.
fn make_ref_quiet(repo: &Repository, target: &str, tip: Oid, who: &Ident, message: &str) -> Result<()> {
    update(repo, &Batch::new("rename a branch", who, message).set(target, tip, None))
}

/// Deletes `target` (still at `tip`) and its reflog, announcing it the way Git does: zeros for both values, and an
/// `aborted` pass of that transaction before the real one (the oracle test compares the sequence).
fn drop_ref(
    repo: &Repository,
    hooks: &mut HookSet,
    target: &str,
    tip: Oid,
    operation: &str,
    cancel: &Cancel,
) -> Result<()> {
    drop_ref_announcing(repo, hooks, target, tip, operation, cancel, false)
}

/// [`drop_ref`] for the old name of a rename: Git (`branch -m`) tells the hook the id the old name had, where `branch -d`
/// gives zeros (`with_old_id`).
fn drop_ref_announcing(
    repo: &Repository,
    hooks: &mut HookSet,
    target: &str,
    tip: Oid,
    operation: &str,
    cancel: &Cancel,
    with_old_id: bool,
) -> Result<()> {
    let line = transaction_line(Format::of_id(tip), with_old_id.then_some(tip), None, target);
    let transaction =
        if with_old_id { RefTransaction::deletion(tip, target) } else { RefTransaction::new(line.clone()) };
    transaction.prepare_deletion(hooks, cancel)?;
    if let Err(error) = refs::delete_ref(repo, target, tip, operation) {
        ended(hooks, "aborted", &line);
        return Err(error);
    }
    ended(hooks, "committed", &line);
    remove_log(repo, target);
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ settings

// ------------------------------------------------------------------------------------------------------ create

/// Takes back a branch this call made a moment ago (nothing else points at it): the ref and its reflog, and the
/// settings this call gave it (`written`), beside what other programs have saved since. Returns what had to stay.
fn take_back_branch(
    repo: &Repository,
    name: &str,
    tip: Oid,
    written: Option<&config_text::Written>,
    operation: &str,
) -> Vec<String> {
    crate::ref_store::take_back_ref(repo, &branch_ref(name), tip, operation);
    // (settings that a branch of this name left before stay as they are)
    written.map_or_else(Vec::new, |written| {
        written.take_back_settings(operation, ("branch", name), &config_text::Written::UPSTREAM)
    })
}

/// Git's refusal of a branch name whose folder is a branch (`old/y` while `old` exists) or that is a folder of branches
/// (`old` while `old/y` exists), in Git's words.
fn refuse_name_conflict(repo: &Repository, name: &str) -> Result<()> {
    let target = branch_ref(name);
    let refuse = |held: &str| {
        git_error(format!("fatal: cannot lock ref '{target}': '{held}' exists; cannot create '{target}'"), 128)
    };
    for (at, _) in name.match_indices('/') {
        let parent = branch_ref(&name[..at]);
        if repo.find_reference(&parent).is_ok() {
            return Err(refuse(&parent));
        }
    }
    let mut inside = repo.references_glob(&format!("{target}/*")).map_err(|error| super::fatal(&error))?;
    if let Some(Ok(first)) = inside.next() {
        return Err(refuse(&String::from_utf8_lossy(first.name_bytes())));
    }
    Ok(())
}

/// `git switch --create <name>`: a branch at HEAD, then HEAD on it. The files do not change.
pub fn create_branch(git: &Git, location: &RepositoryLocation, name: &str, cancel: &Cancel) -> Result<()> {
    const OP: &str = "create a branch";
    cancel.check()?;
    validate(name)?;
    let repo = super::open_for_write(git, location, OP)?;
    super::interrupted_merge::before_write(&repo, OP)?;
    guards::refuse_state_for_switch(&repo)?;
    guards::refuse_valueless(&repo.config()?, OP, &["branch.autosetuprebase"])?;
    if exists(&repo, name) {
        return Err(git_error(format!("fatal: a branch named '{name}' already exists"), 128));
    }
    refuse_name_conflict(&repo, name)?;
    refuse_the_place_of_another(&repo, name, None)?;
    let head = HeadState::read_to_write(&repo)?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction", "post-checkout"])?;
    let Some(tip) = head.commit() else {
        return point_unborn_head(&repo, &mut hooks, &head, name, OP, cancel);
    };
    let current = match &head {
        HeadState::Branch { name, .. } => Some(branch_ref(name)),
        _ => None,
    };
    let follows = new_branch::follows(
        &crate::config_value::as_they_are(&repo)?,
        super::format_of(&repo)?,
        name,
        current.as_deref(),
        OP,
    )?;
    let target = branch_ref(name);
    let lock = HeadLock::take(&repo, OP)?;
    lock.verify(&head)?;

    // (a configuration that cannot be read stops the call before the branch is made)
    config_text::read_text(&location.common_directory.join("config"))?;
    super::failpoint("create:ref").map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
    make_ref(&repo, &mut hooks, &target, tip, &who, "branch: Created from HEAD", cancel)?;
    let mut written = None;
    let undo = |written: &Option<config_text::Written>, error: anyhow::Error| {
        config_text::with_left(error, &take_back_branch(&repo, name, tip, written.as_ref(), OP))
    };
    if let Some(follows) = &follows {
        let set = super::failpoint("create:upstream")
            .map_err(|e| git_error(format!("fatal: cannot write config: {e}"), 128))
            .and_then(|()| config_text::Written::upstream(&location.common_directory, OP, name, follows));
        match set {
            Ok(set) => written = Some(set),
            Err(error) => return Err(undo(&written, error)),
        }
    }

    let line = symbolic_line(Format::of_id(tip), name);
    let message = format!("checkout: moving from {} to {name}", head.reflog_name());
    if let Err(error) = prepared(&mut hooks, &line, cancel) {
        return Err(undo(&written, error));
    }
    let moved = super::failpoint("create:head")
        .map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))
        .and_then(|()| lock.write_symref(name, Some(LogEntry { old: tip, new: tip, who: &who, message: &message })));
    if let Err(error) = moved {
        ended(&mut hooks, "aborted", &line);
        return Err(undo(&written, error));
    }
    ended(&mut hooks, "committed", &line);
    leave_branch_state(git, &repo, &mut hooks, cancel);
    let hook = hooks.run(
        "post-checkout",
        &[tip.to_string(), tip.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    // The branch exists; a `post-checkout` that fails makes the call fail with exit code 1 and the hook's output, as
    // `git switch --create` does.
    if let Ok(Some(run)) = hook
        && run.code != 0
    {
        // `git switch --create` has printed "Switched to a new branch" by then, and exits 1 whatever the hook's code was
        return Err(git_error(format!("Switched to a new branch '{name}'\n{}", run.output.trim_end()), 1));
    }
    Ok(())
}

/// Before the first commit there is no branch to create: HEAD is pointed at the new name, as Git does. No reflog and
/// no `post-checkout`.
fn point_unborn_head(
    repo: &Repository,
    hooks: &mut HookSet,
    head: &HeadState,
    name: &str,
    operation: &str,
    cancel: &Cancel,
) -> Result<()> {
    let lock = HeadLock::take(repo, operation)?;
    lock.verify(head)?;
    let line = symbolic_line(super::format_of(repo)?, name);
    prepared(hooks, &line, cancel)?;
    if let Err(error) = lock.write_symref(name, None) {
        ended(hooks, "aborted", &line);
        return Err(error);
    }
    ended(hooks, "committed", &line);
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ delete

/// The commit of the branch's upstream; None where it has none, or that is gone.
fn upstream_of(repo: &Repository, name: &str, operation: &str) -> Result<Option<Oid>> {
    // (its remote, its name there and the rules of that remote belong together)
    let config = crate::config_value::as_they_are(repo)?;
    let followed = Upstreams::of_one(repo, &config, super::format_of(repo)?).of(name);
    // (not "it has none": the branch would be compared with HEAD instead, and can be lost)
    let followed = followed.map_err(|why| unsupported_error(operation, format!("{why}; nothing was changed")))?;
    match followed {
        // (nor when it cannot be read: Git compares with HEAD then, and deletes the branch)
        Some(upstream) => crate::network_current::id_of(repo, &upstream),
        None => Ok(None),
    }
}

/// `git branch --delete -- <name>` (`force`: `-D`). The checks are Git's: not in use by any worktree, and merged into
/// its upstream, or into HEAD when it has none.
pub fn delete_branch(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
    force: bool,
    cancel: &Cancel,
) -> Result<BranchDeleted> {
    const OP: &str = "delete a branch";
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    let given = name;
    let name = &*crate::ref_store::one_spelling(&repo, given, OP)?;
    let Some(tip) = refs::exactly(&repo, &branch_ref(name))? else {
        return Err(git_error(format!("error: branch '{name}' not found"), 1));
    };
    let uses = branch_uses(&repo, name, true, UsesOf::Branch)?;
    if !uses.is_empty() {
        return Err(branch_in_use_error(&uses, name, BranchVerb::Delete));
    }
    if !force {
        let reference_tip =
            upstream_of(&repo, name, OP)?.or_else(|| HeadState::read(&repo).ok().and_then(|h| h.commit()));
        let merged = match reference_tip {
            Some(base) => leads_to(&repo, base, tip, cancel)?,
            None => false,
        };
        if !merged {
            return Err(git_error(
                format!(
                    "error: the branch '{name}' is not fully merged.\nIf you are sure you want to delete it, run 'git branch -D {name}'."
                ),
                1,
            ));
        }
    }
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    // the settings are read and `config.lock` taken before the branch goes: a config that cannot be edited stops the
    // delete with nothing changed, and nobody can change it between the two steps
    let config = config_text::ConfigEdit::begin(&location.common_directory, OP)?;
    let mut without = config_text::remove_branch_sections(config.text(), name);
    if given != name {
        // (settings that were made for the listed name)
        let text = without.as_deref().unwrap_or(config.text());
        without = config_text::remove_branch_sections(text, given).or(without);
    }
    super::failpoint("delete:ref").map_err(|e| git_error(format!("fatal: cannot remove the ref: {e}"), 128))?;
    drop_ref(&repo, &mut hooks, &branch_ref(name), tip, OP, cancel)?;
    // the branch is gone; its settings go with it. A failure here leaves settings of a branch that no longer exists.
    if let Some(text) = without {
        super::failpoint("delete:config")
            .map_err(|e| git_error(format!("fatal: cannot write config.lock: {e}"), 128))
            .and_then(|()| config.commit(&text))
            .map_err(|e| {
                super::partial_error(
                    OP,
                    format!(
                        "The branch '{name}' was deleted (it was {tip}), but its settings could not be removed: {e}"
                    ),
                )
            })?;
    }
    Ok(BranchDeleted { name: name.to_string(), tip: tip.to_string() })
}

// ------------------------------------------------------------------------------------------------------ rename

fn admin_folder(repo: &Repository, place: &str) -> PathBuf {
    if place == "main worktree" {
        repo.commondir().to_path_buf()
    } else {
        repo.commondir().join("worktrees").join(place)
    }
}

/// Re-points one worktree's HEAD (its `HEAD.lock` already held) to the new name, and logs it.
fn repoint_head(lock: HeadLock, new: &str, old: Oid, tip: Oid, who: &Ident, message: &str) -> Result<()> {
    super::failpoint("rename:head").map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))?;
    // Git re-points each HEAD with a symbolic-ref update whose old value is unknown: zeros in every worktree's log
    lock.write_symref(new, Some(LogEntry { old, new: tip, who, message }))
}

/// One name is a folder of the other (`x` and `x/y`): both cannot be loose files at once.
fn names_conflict(a: &str, b: &str) -> bool {
    a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// `git branch --move <old> <new>`. See the module documentation for the order and the failure rules.
pub fn rename_branch(git: &Git, location: &RepositoryLocation, old: &str, new: &str, cancel: &Cancel) -> Result<()> {
    const OP: &str = "rename a branch";
    cancel.check()?;
    validate(new)?;
    let repo = super::open_for_write(git, location, OP)?;
    let (old, new) = (&*crate::ref_store::one_spelling(&repo, old, OP)?, &*git.new_branch_name(location, new));
    let head = HeadState::read(&repo)?;
    let Some(tip) = refs::exactly(&repo, &branch_ref(old))? else {
        return rename_unborn(git, location, &repo, &head, old, new, cancel);
    };
    if old == new {
        return Ok(());
    }
    let common = repo.commondir();
    let is_there = exists(&repo, new);
    let has_files = !crate::ref_store::has_tables(common);
    // (the file of the old name answers for the new one where the disk has one for both)
    // (and on a Mac the two forms of an accent are never two branches: `one_spelling` has refused what is stored under both)
    let is_accent = has_files && crate::same_names::is_one_file(&branch_ref(old), &branch_ref(new));
    let is_another = is_there && !is_accent && !(has_files && !refs::is_listed(&repo, &branch_ref(new))?);
    let is_one_file = !is_another && has_files && refs::share_a_name(common, &branch_ref(old), &branch_ref(new), OP)?;
    if is_one_file {
        refuse_shared_folder(&repo, old, new, OP)?;
    } else if is_there {
        return Err(git_error(format!("fatal: a branch named '{new}' already exists"), 128));
    }
    refuse_the_place_of_another(&repo, new, Some(old))?;
    let uses = branch_uses(&repo, old, true, UsesOf::Head)?;
    if let Some(other) = uses.iter().find(|u| u.kind != UseKind::CheckedOut) {
        return Err(unsupported_error(
            OP,
            format!("{} has a {} on it; finish or abort that first", other.place, other.reason()),
        ));
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let message = format!("Branch: renamed {} to {}", branch_ref(old), branch_ref(new));
    let (old_ref_name, new_ref) = (branch_ref(old), branch_ref(new));
    let log_all = repo.config().ok().and_then(|c| c.get_bool("core.logallrefupdates").ok()).unwrap_or(true);

    // 0. Everything that can be refused is refused before a ref changes: the HEAD of every worktree that has the old
    // name (each lock held until its HEAD is moved), `config.lock`, the new settings, the old reflog (one that cannot
    // be read stops the rename; one that does not exist is empty) and the new reflog in a file of its own.
    let mut head_locks: Vec<(HeadLock, bool)> = Vec::new();
    // the HEADs that name the branch otherwise than it is stored (`topic` for `Topic`, where the disk has one file for both)
    let mut otherwise: Vec<(PathBuf, HeadLock, bool)> = Vec::new();
    for used in uses.iter().filter(|u| u.kind == UseKind::CheckedOut) {
        let admin = admin_folder(&repo, &used.place);
        let lock = HeadLock::take_in(&admin, OP, log_all)?;
        let is_own = admin.components().eq(repo.path().components());
        let named = lock.content();
        match named.strip_prefix("ref: ").filter(|name| *name != old_ref_name) {
            Some(name) if OneBranch::read(&repo)?.is_one(name, &old_ref_name)? => otherwise.push((admin, lock, is_own)),
            _ => {
                lock.verify_symref(&old_ref_name)?;
                head_locks.push((lock, is_own));
            }
        }
    }
    super::failpoint("rename:config-lock")
        .map_err(|e| git_error(format!("fatal: unable to create config.lock: {e}"), 128))?;
    let config = config_text::ConfigEdit::begin(&location.common_directory, OP)?;
    let new_config = config_text::rename_branch_sections(config.text(), old, new);
    let old_log_path = log_file(repo.commondir(), &old_ref_name);
    let old_log: Vec<u8> = match crate::held_file::read(&old_log_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            return Err(git_error(
                format!(
                    "fatal: cannot read the reflog of '{old}' ({e}); the branch was not renamed and nothing was changed"
                ),
                128,
            ));
        }
    };
    // its reflog is the old one, byte for byte, plus Git's rename entry
    let mut text = old_log.clone();
    text.extend_from_slice(now_line(tip, tip, &who, &message).as_bytes());
    let mut staged = StagedLog::write(repo.commondir(), &text, &old_log_path)?;
    cancel.check()?;
    refs::refuse_held(&repo, &old_ref_name, OP)?;
    // These get the stored name first, which leads to the same commit: from here on this is a rename like any other, also for
    // what goes on with it after this process died.
    for (admin, lock, is_own) in otherwise {
        super::failpoint("rename:stored-name")
            .map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}; nothing was changed"), 128))?;
        lock.write_symref(old, None)?;
        let lock = HeadLock::take_in(&admin, OP, log_all)?;
        lock.verify_symref(&old_ref_name)?;
        head_locks.push((lock, is_own));
    }
    if is_one_file {
        let change = Respelling::lock(&repo, &old_ref_name, &new_ref, tip, OP)?;
        let renamed = Renamed { new, tip, found: tip, who: &who, message: &message };
        return respell(&repo, &mut hooks, change, &renamed, head_locks, (config, new_config), staged, cancel);
    }

    let new_log = log_file(repo.commondir(), &new_ref);
    let conflict = names_conflict(old, new);
    // what the caller is told when a step after the first ref change fails: what is really there
    let mut old_gone = false;
    let mut _temporary = None;
    let report = |old_gone: bool, what: &str| {
        if old_gone {
            git_error(
                format!("error: the branch is now '{new}' ('{old}' is gone) but {what}. No commit was lost."),
                128,
            )
        } else {
            git_error(
                format!(
                    "error: the branch was copied to '{new}' but {what}; '{old}' is still there. Nothing was lost."
                ),
                128,
            )
        }
    };
    // undoing the copy is allowed only while the old name is still where it was
    let undo_new = |repo: &Repository| -> bool {
        if repo.find_reference(&old_ref_name).ok().and_then(|r| r.target()) != Some(tip) {
            return false;
        }
        let removed = refs::delete_ref(repo, &new_ref, tip, OP).is_ok();
        if removed {
            remove_log(repo, &new_ref);
        }
        removed
    };

    // 1. the new name
    if conflict {
        let temporary = rename_through_a_temporary_name(
            &repo,
            &mut hooks,
            old,
            new,
            tip,
            &who,
            &old_log,
            &message,
            &mut staged,
            cancel,
        )?;
        old_gone = true;
        // (dropped at the end: until HEAD names the new branch a process that dies must leave a trace)
        _temporary = Some(temporary);
    } else {
        super::failpoint("rename:new-ref")
            .map_err(|e| git_error(format!("fatal: cannot create a ref: {e}; nothing was changed"), 128))?;
        make_ref_quiet(&repo, &new_ref, tip, &who, &message)?;
    }
    // Once the old name is gone the rename is driven to its end whatever a step reports: HEAD must name the branch that
    // exists, so the reflog, the settings and each HEAD are all tried, and what failed is said at the end.
    let mut problems: Vec<String> = Vec::new();
    if let Err(error) = staged.install(&new_log) {
        let detail = format!("its reflog could not be written ({error})");
        if !old_gone {
            return Err(if undo_new(&repo) {
                git_error(format!("fatal: cannot rename the branch: {detail}. Nothing was changed."), 128)
            } else {
                report(false, &detail)
            });
        }
        staged.keep = true;
        problems.push(format!("{detail}; the reflog was kept in {}", staged.path.display()));
    }

    // 2. the branch's configuration
    let mut settings = None;
    if let Some(edited) = new_config {
        let committed = super::failpoint("rename:config")
            .map_err(|e| git_error(format!("fatal: cannot write config.lock: {e}"), 128))
            .and_then(|()| config.commit_kept(&edited));
        match committed {
            Ok(written) => settings = Some(written),
            Err(error) if !old_gone => {
                return Err(if undo_new(&repo) { error } else { report(false, "its settings could not be copied") });
            }
            Err(error) => problems.push(format!("its settings could not be copied ({error})")),
        }
    } else {
        drop(config);
    }

    // (asked once more now that the new name has its file: when the old one's is the same, it is never deleted, nor undone)
    let common = repo.commondir();
    if !conflict && crate::same_names::same_file(&common.join(&old_ref_name), &common.join(&new_ref)) {
        return Err(report(false, "this disk has one file for both names"));
    }
    // 4. the old name, only if it is still where it was (already gone when a temporary name was used)
    if !conflict
        && let Err(error) = super::failpoint("rename:old-ref")
            .map_err(|e| git_error(format!("fatal: cannot remove a ref: {e}"), 128))
            .and_then(|()| drop_ref_announcing(&repo, &mut hooks, &old_ref_name, tip, OP, cancel, true))
    {
        // the settings and the new name go back, the settings first: the name that is left has them
        let old_there = repo.find_reference(&old_ref_name).ok().and_then(|r| r.target()) == Some(tip);
        let left = settings.filter(|_| old_there).and_then(|s| s.take_back_whole(OP, "the settings of the new name"));
        let cause = match super::lock_held(&error) {
            Some(held) => format!("another program is using this repository: {}. {}", held.what(), held.advice()),
            None => error.to_string().trim_start_matches("fatal: ").trim_end_matches('.').to_string(),
        };
        if undo_new(&repo) && left.is_none() {
            return Err(match super::hooks::hook_failed(&error) {
                Some(_) => error,
                None => git_error(
                    format!(
                        "fatal: cannot rename the branch: '{old}' could not be removed ({cause}). Nothing was changed."
                    ),
                    128,
                ),
            });
        }
        let detail = format!("the old name could not be removed ({cause})");
        return Err(config_text::with_left(report(false, &detail), &Vec::from_iter(left)));
    }
    // 3. Git then moves the symbolic HEAD of each working folder that had the branch, after the ref itself was renamed:
    // one transaction each, with no old value, announced before the write. A hook that refuses `preparing` or `prepared`
    // stops here with the branch renamed and that HEAD (and the ones after it) still naming the old name, as it does in
    // Git (the lock of each HEAD was taken before anything changed, so what is refused is only the hook).
    let renamed = Renamed { new, tip, found: zero_beside(tip), who: &who, message: &message };
    renamed.move_heads(head_locks, &mut hooks, &mut problems, cancel)?;
    if !problems.is_empty() {
        return Err(report(true, &problems.join("; ")));
    }
    Ok(())
}

/// What each HEAD is told when it follows a branch to its new name.
struct Renamed<'a> {
    new: &'a str,
    tip: Oid,
    /// What HEAD leads to under the old name by then, for its reflog: nothing, or the branch where the disk has one name for both.
    found: Oid,
    who: &'a Ident,
    message: &'a str,
}

impl Renamed<'_> {
    /// Points every HEAD that had the branch at the new name. An error is a hook that refused; what could not be written is one
    /// of the `problems`.
    fn move_heads(
        &self,
        head_locks: Vec<(HeadLock, bool)>,
        hooks: &mut HookSet,
        problems: &mut Vec<String>,
        cancel: &Cancel,
    ) -> Result<()> {
        let Renamed { new, tip, who, message, .. } = *self;
        let moved = format!("{} ref:{} HEAD\n", zero_beside(tip), branch_ref(new));
        // The worktree Git runs in also logs the removal of the old name on its HEAD, with the removal itself (so it is there
        // even when a hook refuses the HEAD move that follows).
        for (lock, is_own) in &head_locks {
            if *is_own {
                lock.append_log(&LogEntry { old: tip, new: zero_beside(tip), who, message });
            }
        }
        for (lock, _) in head_locks {
            prepared(hooks, moved.as_bytes(), cancel)?;
            match repoint_head(lock, new, self.found, tip, who, message) {
                Ok(()) => ended(hooks, "committed", moved.as_bytes()),
                Err(error) => {
                    ended(hooks, "aborted", moved.as_bytes());
                    problems.push(format!("the HEAD of a working folder could not be moved to it ({error})"));
                }
            }
        }
        Ok(())
    }
}

/// Where the disk has one folder for two spellings, it has one of them for all branches in it: with `Feature/y` beside it,
/// `Feature/x` cannot become `feature/x`, the next commit's file would be `Feature/x` again.
fn refuse_shared_folder(repo: &Repository, old: &str, new: &str, operation: &str) -> Result<()> {
    use crate::same_names::{composed, same_file};
    let (common, old, new) = (repo.commondir(), branch_ref(old), branch_ref(new));
    // (a folder that cannot be opened is among them with a `/` at its end: what is in it has its spelling)
    let (names, shut) = crate::ref_store::names_and_shut(repo)?;
    for name in names.iter().chain(&shut) {
        if *name == old {
            continue;
        }
        for ((one, _), (other, _)) in name.match_indices('/').zip(new.match_indices('/')) {
            let (one, other) = (&name[..one], &new[..other]);
            // (a packed branch has no folder to ask, so the letters count as well: that refuses more, and loses nothing)
            let is_alike = || {
                composed(one).to_lowercase() == composed(other).to_lowercase()
                    || same_file(&common.join(one), &common.join(other))
            };
            if composed(one) != composed(other) && is_alike() {
                if name.ends_with('/') {
                    return Err(unsupported_error(
                        operation,
                        format!(
                            "the folder '{name}' cannot be opened, and this file system has one folder for '{one}' and \
                             '{other}'. Nothing was changed"
                        ),
                    ));
                }
                return Err(unsupported_error(
                    operation,
                    format!(
                        "the branch '{}' is in the folder '{}' too, and this file system has one folder for both \
                         spellings; rename the branches of that folder to another folder first. Nothing was changed",
                        name.trim_start_matches("refs/heads/"),
                        one.trim_start_matches("refs/heads/")
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The rename where the two names are one file. The hook hears what it hears of every rename, the old name's removal first: that
/// is refused with nothing changed. ("committed" comes when the new name is there; the old one leaves `packed-refs` last.)
#[allow(clippy::too_many_arguments)]
fn respell(
    repo: &Repository,
    hooks: &mut HookSet,
    change: Respelling,
    renamed: &Renamed<'_>,
    head_locks: Vec<(HeadLock, bool)>,
    (config, new_config): (config_text::ConfigEdit, Option<String>),
    mut staged: StagedLog,
    cancel: &Cancel,
) -> Result<()> {
    const OP: &str = "rename a branch";
    let (new, tip) = (renamed.new, renamed.tip);
    let old_ref = change.old().to_string();
    let old = old_ref.strip_prefix("refs/heads/").unwrap_or(&old_ref);
    let line = transaction_line(Format::of_id(tip), Some(tip), None, &old_ref);
    RefTransaction::deletion(tip, &old_ref).prepare_deletion(hooks, cancel)?;
    // until the file is gone everything can go back
    let mut settings = None;
    let begun = change.begin().and_then(|()| {
        if let Some(edited) = new_config {
            super::failpoint("rename:config")
                .map_err(|e| git_error(format!("fatal: cannot write config.lock: {e}"), 128))?;
            settings = Some(config.commit_kept(&edited)?);
        }
        change.remove_file()
    });
    if let Err(error) = begun {
        ended(hooks, "aborted", &line);
        let left = settings.and_then(|s| s.take_back_whole(OP, "the settings of the new name"));
        let taken_back = change.take_back();
        let cause = error.to_string().trim_start_matches("fatal: ").trim_end_matches('.').to_string();
        let error = match taken_back {
            Ok(()) if left.is_none() => {
                git_error(format!("fatal: cannot rename the branch: {cause}. Nothing was changed."), 128)
            }
            Ok(()) => git_error(format!("error: the branch is still '{old}': {cause}. No commit was lost."), 128),
            Err(_) => git_error(
                format!(
                    "error: both '{old}' and '{new}' may be there now, at the same commit: {cause}. No commit was lost."
                ),
                128,
            ),
        };
        return Err(config_text::with_left(error, &Vec::from_iter(left)));
    }
    ended(hooks, "committed", &line);
    let mut problems = Vec::new();
    let new_log = log_file(repo.commondir(), &branch_ref(new));
    if let Err(error) = staged.install(&new_log) {
        // (the old log is still in its place, which is this name's too)
        problems.push(format!("the rename could not be written to its reflog ({error})"));
    } else {
        let old_log = log_file(repo.commondir(), &old_ref);
        if crate::same_names::same_file(&old_log, &new_log) {
            // a file that is put over one in another spelling keeps that one's name on some disks
            let _ = std::fs::rename(&old_log, &new_log);
        } else {
            remove_log(repo, &old_ref);
        }
    }
    let refused = renamed.move_heads(head_locks, hooks, &mut problems, cancel);
    if refused.is_ok() && problems.iter().any(|problem| problem.starts_with("the HEAD")) {
        // a HEAD that still has the old name keeps its branch
        return Err(git_error(
            format!(
                "error: the branch is now '{new}', and '{old}' is still there: {}. No commit was lost.",
                problems.join("; ")
            ),
            128,
        ));
    }
    if let Err(error) = change.finish() {
        problems.push(format!("'{old}' is still there too ({error})"));
    }
    refused?;
    if problems.is_empty() {
        return Ok(());
    }
    Err(git_error(format!("error: the branch is now '{new}', but {}. No commit was lost.", problems.join("; ")), 128))
}

/// `x` to `x/y` (or back): the loose ref of one is a file where the other needs a folder. The branch is kept as a
/// temporary name while the old name goes and the new one is made. Once the old name is gone the new one is never deleted
/// again, whatever fails. The temporary name is the caller's to hold until the reflog, the settings and HEAD have moved:
/// it is what [`interrupted_rename`] finds.
#[allow(clippy::too_many_arguments)]
fn rename_through_a_temporary_name<'r>(
    repo: &'r Repository,
    hooks: &mut HookSet,
    old: &str,
    new: &str,
    tip: Oid,
    who: &Ident,
    old_log: &[u8],
    message: &str,
    staged: &mut StagedLog,
    cancel: &Cancel,
) -> Result<TemporaryName<'r>> {
    const OP: &str = "rename a branch";
    let temporary = (0..)
        .map(|n| format!("refs/heads/sgd-renaming-{}-{n}", std::process::id()))
        .find(|name| repo.find_reference(name).is_err())
        .expect("an unused name");
    super::failpoint("rename:temporary-ref").map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
    update(repo, &Batch::new(OP, who, message).set(&temporary, tip, None))?;
    let (old_ref, new_ref) = (branch_ref(old), branch_ref(new));
    let drop_temporary = |repo: &Repository| {
        if refs::delete_ref(repo, &temporary, tip, OP).is_ok() {
            remove_log(repo, &temporary);
        }
    };
    let old_there = |repo: &Repository| repo.find_reference(&old_ref).ok().and_then(|r| r.target()) == Some(tip);
    let step = super::failpoint("rename:old-ref")
        .map_err(|e| git_error(format!("fatal: cannot remove a ref: {e}"), 128))
        .and_then(|()| drop_ref_announcing(repo, hooks, &old_ref, tip, OP, cancel, true));
    if let Err(error) = step {
        if old_there(repo) {
            drop_temporary(repo);
            return Err(error);
        }
        staged.keep = true;
        return Err(super::partial_error(
            OP,
            format!(
                "The branch is now only under the name {temporary} (it was '{old}'); it could not be completed: {error}. \
                 Its reflog is kept in {}",
                staged.path.display()
            ),
        ));
    }
    let made = super::failpoint("rename:new-ref")
        .map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))
        .and_then(|()| make_ref_quiet(repo, &new_ref, tip, who, message));
    if let Err(error) = made {
        // put the old name back, with its reflog, byte for byte
        let back = update(repo, &Batch::new(OP, who, message).set(&old_ref, tip, None))
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let log = log_file(repo.commondir(), &old_ref);
                log.parent()
                    .map_or(Ok(()), super::sharing::create_folders)
                    .and_then(|()| super::sharing::write(&log, old_log))
                    .map_err(|e| e.to_string())
            });
        if back.is_ok() {
            drop_temporary(repo);
            return Err(error);
        }
        staged.keep = true;
        return Err(super::partial_error(
            OP,
            format!(
                "The branch is now only under the name {temporary} (it was '{old}'); the new name could not be made \
                 ({error}) and the old one could not be put back. Its reflog is kept in {}",
                staged.path.display()
            ),
        ));
    }
    Ok(TemporaryName { repo, name: temporary, tip })
}

/// The temporary name of a rename that is under way. It goes when this does, whatever the outcome (the new name is there
/// by then); a process that dies leaves it.
struct TemporaryName<'r> {
    repo: &'r Repository,
    name: String,
    tip: Oid,
}

impl Drop for TemporaryName<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() && refs::delete_ref(self.repo, &self.name, self.tip, "rename a branch").is_ok() {
            remove_log(self.repo, &self.name);
        }
    }
}

/// Before the first commit the branch has no ref: only HEAD names it, and the settings move.
fn rename_unborn(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    head: &HeadState,
    old: &str,
    new: &str,
    cancel: &Cancel,
) -> Result<()> {
    const OP: &str = "rename a branch";
    if !matches!(head, HeadState::Branch { name, target: None } if name == old) {
        return Err(git_error(format!("fatal: no branch named '{old}'"), 128));
    }
    if old == new {
        return Ok(());
    }
    if exists(repo, new) {
        return Err(git_error(format!("fatal: a branch named '{new}' already exists"), 128));
    }
    HeadState::read_to_write(repo)?;
    refuse_the_place_of_another(repo, new, None)?;
    let mut hooks = HookSet::locate(git, repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let lock = HeadLock::take(repo, OP)?;
    lock.verify(head)?;
    let line = symbolic_line(super::format_of(repo)?, new);
    prepared(&mut hooks, &line, cancel)?;
    if let Err(error) = config_text::edit_config(&location.common_directory, OP, |text| {
        config_text::rename_branch_sections(text, old, new)
    }) {
        ended(&mut hooks, "aborted", &line);
        return Err(error);
    }
    if let Err(error) = lock.write_symref(new, None) {
        ended(&mut hooks, "aborted", &line);
        return Err(super::partial_error(
            OP,
            format!("The settings of '{old}' were moved to '{new}', but HEAD could not be pointed at it: {error}"),
        ));
    }
    ended(&mut hooks, "committed", &line);
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ switch

/// What `switch` goes to.
enum Target {
    Local {
        id: Oid,
    },
    /// Exists on exactly one remote only: Git creates the local branch from it and sets it to track it.
    Remote {
        id: Oid,
        tracking_ref: String,
        /// What the new branch is to follow.
        follows: Option<Follows>,
    },
}

impl Target {
    fn id(&self) -> Oid {
        match self {
            Target::Local { id } | Target::Remote { id, .. } => *id,
        }
    }
}

/// The commit the reference `name` is at, also when its name is not UTF-8 (libgit2 finds such a one only in the list).
fn commit_at(repo: &Repository, name: &[u8]) -> Result<Option<Oid>> {
    let id = |reference: git2::Reference<'_>| reference.resolve().ok().and_then(|direct| direct.target());
    if let Ok(name) = std::str::from_utf8(name) {
        return Ok(crate::network_current::usable(repo, name)?.and_then(id));
    }
    for reference in repo.references().map_err(|e| super::fatal(&e))? {
        let reference = reference.map_err(|e| super::fatal(&e))?;
        if reference.name_bytes() == name {
            return Ok(id(reference));
        }
    }
    Ok(None)
}

fn resolve_target(repo: &Repository, name: &str) -> Result<Target> {
    const OP: &str = "switch branches";
    if let Some(id) = crate::network_current::usable(repo, &branch_ref(name))?.and_then(|r| r.target()) {
        return Ok(Target::Local { id });
    }
    let invalid = || git_error(format!("fatal: invalid reference: {name}"), 128);
    let config = crate::config_value::as_they_are(repo)?;
    if config.get_bool("checkout.guess") == Ok(false) {
        return Err(invalid());
    }
    // whatever bytes a remote's name has, and wherever its rule writes the branch, it counts
    let ids = super::format_of(repo)?;
    let mut candidates = Vec::new();
    for mapped in remote_rules::tracking_refs_of(&config, ids, &branch_ref(name), OP)? {
        if let Some(id) = commit_at(repo, &mapped.reference)? {
            candidates.push((mapped, id));
        }
    }
    let (found, id) = match candidates.len() {
        0 => return Err(invalid()),
        1 => candidates.remove(0),
        n => {
            let preferred = config.get_string("checkout.defaultremote").ok();
            let is_preferred =
                |mapped: &Mapped| preferred.as_ref().is_some_and(|name| mapped.remote == name.as_bytes());
            match candidates.iter().find(|(mapped, _)| is_preferred(mapped)) {
                Some(found) => found.clone(),
                None => {
                    return Err(git_error(
                        format!("fatal: '{name}' matched multiple ({n}) remote tracking branches"),
                        128,
                    ));
                }
            }
        }
    };
    // (shown before anything else is looked at: no branch can be made to follow a name that is not text)
    found.remote_name(OP)?;
    let tracking_ref = found.reference_name(OP)?;
    let follows = new_branch::follows(&config, ids, name, Some(&tracking_ref), OP)?;
    Ok(Target::Remote { id, tracking_ref, follows })
}

/// `git switch -- <name>`.
pub fn switch_branch(git: &Git, location: &RepositoryLocation, name: &str, cancel: &Cancel) -> Result<()> {
    switch_branch_with_notices(git, location, name, cancel).map(|_| ())
}

/// A switch to the branch HEAD is on: nothing moves, but Git writes `checkout: moving from <name> to <name>` to the
/// reflog of HEAD, announces the update, runs `post-checkout` and clears the merge state. In a sparse checkout the files
/// go and come as the patterns say now.
#[allow(clippy::too_many_arguments)]
fn stay_on_branch(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Rc<Repository>,
    head: &HeadState,
    name: &str,
    progress: Option<&dyn Fn(crate::progress::Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    const OP: &str = "switch branches";
    let mut hooks = HookSet::locate(git, repo, OP)?;
    let Some(tip) = head.commit() else {
        leave_branch_state(git, repo, &mut hooks, cancel);
        return Ok(Vec::new());
    };
    let who = committer(git, repo)?;
    hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
    // (as in a switch to another branch: the locks of one that was killed are known by its owner file and removed)
    let mut owner = SwitchOwner::claim(repo.path(), OP)?;
    let lock = HeadLock::take(repo, OP)?;
    owner.locked_head(lock.lock_file())?;
    lock.verify(head)?;
    let notices = match sparse_move::is_on(repo, OP)? {
        true => {
            let config = repo.config()?;
            let reference = branch_ref(name);
            let from = bring::From {
                commit: tip,
                reference: Some(&reference),
                remote: bring::Remote::OfBranch(&config, name),
                stays: bring::NOTHING,
            };
            follow_the_patterns(git, location, repo, (&mut hooks, &mut owner), progress, cancel, (&from, round))?
        }
        false => Vec::new(),
    };
    let line = symbolic_line(Format::of_id(tip), name);
    prepared(&mut hooks, &line, cancel)?;
    let message = format!("checkout: moving from {name} to {name}");
    if let Err(error) = lock.write_symref(name, Some(LogEntry { old: tip, new: tip, who: &who, message: &message })) {
        ended(&mut hooks, "aborted", &line);
        return Err(error);
    }
    ended(&mut hooks, "committed", &line);
    leave_branch_state(git, repo, &mut hooks, cancel);
    let _ = hooks.run(
        "post-checkout",
        &[tip.to_string(), tip.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    Ok(notices)
}

/// Brings the files and the bits of a sparse checkout to what its patterns say now, on the commit that is checked out.
fn follow_the_patterns(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Rc<Repository>,
    (hooks, owner): (&mut HookSet, &mut SwitchOwner),
    progress: Option<&dyn Fn(crate::progress::Progress)>,
    cancel: &Cancel,
    (from, round): (&bring::From<'_>, bring::Round<'_>),
) -> Result<Vec<String>> {
    const OP: &str = "switch branches";
    let mut txn = IndexTxn::begin_in(repo, OP, None)?;
    owner.locked_index(txn.lock_path())?;
    let Some(border) = Border::plan(&txn, &[], &Conflicts::nothing_is_merged(), OP)? else { return Ok(Vec::new()) };
    let request = MoveRequest {
        git,
        location,
        operation: OP,
        wording: Wording::SWITCH,
        changes: &[],
        reading: crate::lfs::store::Reading::new(cancel),
    };
    let token = bring::prove_across(&request, &txn.repo, &txn.index, &border, from, round)?;
    let halfway = |cause: &str| {
        super::partial_error(
            OP,
            format!(
                "Some files already follow the patterns of the sparse checkout, but the saved index was not changed. \
                 Cause: {cause}. Fix that and switch again."
            ),
        )
    };
    mark("plan checked");
    super::refresh::refresh_index(&mut txn, git, OP, touched(&[], Some(&border))).map_err(|error| {
        let cause = error.message();
        git_error(format!("fatal: the index could not be compared with the files ({cause}); nothing was changed"), 128)
    })?;
    mark("index refreshed");
    let files_done = files_done(progress, token.can_cancel());
    let shown = progress.map(|_| &files_done as &dyn Fn(usize, usize));
    let applied = txn.move_files(token, shown).map_err(|stopped| match stopped.changed {
        true => halfway(&stopped.cause),
        false => stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128)),
    })?;
    mark("files moved");
    txn.mark_fresh(applied.written.iter().cloned());
    border.settle(&mut txn).map_err(|error| halfway(error.message()))?;
    let rewritten = txn.commit_if_changed().map_err(|error| halfway(error.message()))?;
    worktree_writer::forget_record(repo.path());
    if rewritten {
        let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new());
    }
    let mut notices = applied.notices;
    notices.extend(request.reading.of_the_download());
    Ok(notices)
}

/// Tells `progress` how many files are done, as Git reports them.
fn files_done(progress: Option<&dyn Fn(crate::progress::Progress)>, can_cancel: bool) -> impl Fn(usize, usize) {
    move |done, total| {
        if let Some(report) = progress {
            report(crate::progress::Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                can_cancel,
                is_remote: false,
                detail: None,
            });
        }
    }
}

/// The operation's name in the messages of a switch.
pub(super) const SWITCH: &str = "switch branches";

/// `git switch -- <name>`, returning the notices of files that could not be handled (as Git prints warnings and goes
/// on): each names a file that was left as it is or as the old branch had it, and that shows as changed.
pub fn switch_branch_with_notices(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    switch_branch_with_progress(git, location, name, None, cancel)
}

/// As [`switch_branch_with_notices`]; with `progress` the files being written are reported as Git reports them
/// ("Updating files", a percentage and counts, never cancellable: the move runs to its end once it has begun).
pub fn switch_branch_with_progress(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
    progress: Option<&dyn Fn(crate::progress::Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    switch_branch_in_round(git, location, name, progress, cancel, bring::Round::ONLY)
}

/// One run of [`bring::rounds`] that only finds the large files a switch to `name` needs and that are not here. Nothing is
/// written, and the person's changes don't matter: they are out of the way when the switch comes. With `and_proves` the
/// switch is also proved, as it will be once a stash has taken those changes: it is refused here for what a stash leaves,
/// such as an ignored file in the way.
pub(crate) fn large_files_for_switch(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
    and_proves: bool,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<()> {
    const OP: &str = SWITCH;
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    super::stopped_switch::refuse_another(git, &repo, name, cancel)?;
    guards::refuse_state_for_switch(&repo)?;
    let target = resolve_target(&repo, name)?;
    let head = HeadState::read(&repo)?;
    if matches!(target, Target::Local { .. }) {
        if matches!(&head, HeadState::Branch { name: current, .. } if current == name) {
            return Ok(());
        }
        let uses = branch_uses(&repo, name, false, UsesOf::Head)?;
        if !uses.is_empty() {
            return Err(branch_in_use_error(&uses, name, BranchVerb::Switch));
        }
    }
    let new_tree = repo.find_commit(target.id()).and_then(|commit| commit.tree()).map_err(|e| super::fatal(&e))?;
    let old_tree = head.commit().and_then(|id| repo.find_commit(id).ok()).and_then(|commit| commit.tree().ok());
    let changes = checkout_guards::changes(&repo, old_tree.as_ref(), &new_tree)?;
    // (in a sparse checkout only the index under the lock says which files are there)
    let left = match and_proves && !sparse_move::is_on(&repo, OP)? {
        true => without_the_stashed(git, location, &repo, &changes)?,
        false => None,
    };
    let changes = sparse_move::changes_ahead(&repo, changes, &Conflicts::nothing_is_merged(), OP)?;
    let config = repo.config()?;
    let reference = branch_ref(name);
    let from = bring::From {
        commit: target.id(),
        reference: Some(&reference),
        remote: remote_of(&config, &target, name),
        stays: bring::NOTHING,
    };
    let reading = crate::lfs::store::Reading::new(cancel);
    bring::listed(&reading, &from, round, || {
        super::worktree_lfs::look_ahead(git, &repo, &new_tree, OP, &changes, &reading)
    })?;
    let Some(left) = left else { return Ok(()) };
    let seen = SeenIndex::read(&repo, OP)?;
    let request = MoveRequest { git, location, operation: OP, wording: Wording::SWITCH, changes: &left, reading };
    bring::prove(&request, &repo, seen.index(), &from, round).map(drop)
}

/// The changes of a switch that have nothing to do with what a stash takes away before it: these files are as they will be
/// then. None: that can't be told, because the stash takes a file of rules too, by which the others are judged.
fn without_the_stashed(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    changes: &[Change],
) -> Result<Option<Vec<Change>>> {
    let config = repo.config()?;
    let folds =
        crate::config_value::flag(&config, "core.ignorecase").map_err(|value| value.unsupported(SWITCH))? == Some(true);
    let name = |path: &str| {
        let path = path.trim_end_matches('/');
        if folds { path.to_lowercase() } else { path.to_string() }
    };
    let status = git.status(location)?;
    let stashed: std::collections::BTreeSet<String> = status
        .changes
        .iter()
        .flat_map(|change| [Some(&change.path), change.old_path.as_ref()])
        .flatten()
        .map(|p| name(p))
        .collect();
    if stashed.iter().any(|path| [".gitattributes", ".gitignore"].contains(&path.rsplit('/').next().unwrap_or(path))) {
        return Ok(None);
    }
    let is_apart = |path: &str| {
        let path = name(path);
        let below = format!("{path}/");
        let above = path.match_indices('/').any(|(at, _)| stashed.contains(&path[..at]));
        !above
            && !stashed.contains(&path)
            && !stashed.range(below.clone()..).next().is_some_and(|other| other.starts_with(&below))
    };
    Ok(Some(changes.iter().filter(|change| is_apart(&change.path)).cloned().collect()))
}

/// The remote that the branch `name` comes from.
fn remote_of<'a>(config: &'a git2::Config, target: &'a Target, name: &'a str) -> bring::Remote<'a> {
    match target {
        Target::Remote { follows, .. } => bring::Remote::named(follows.as_ref().map(|follows| follows.remote.as_str())),
        Target::Local { .. } => bring::Remote::OfBranch(config, name),
    }
}

/// The same as one run of [`bring::rounds`]. (Without them, large files that are missing are refused.)
pub(crate) fn switch_branch_in_round(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
    progress: Option<&dyn Fn(crate::progress::Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    const OP: &str = SWITCH;
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    let _keeping = kept_trees::keep(&repo);
    mark("repository opened");
    super::interrupted_merge::before_write(&repo, OP)?;
    super::stopped_switch::refuse_another(git, &repo, name, cancel)?;
    guards::refuse_state_for_switch(&repo)?;
    guards::refuse_valueless(
        &repo.config()?,
        OP,
        &["checkout.guess", "checkout.defaultremote", "branch.autosetuprebase"],
    )?;
    let target = resolve_target(&repo, name)?;
    let target_id = target.id();
    if matches!(target, Target::Remote { .. }) {
        refuse_the_place_of_another(&repo, name, None)?;
    }
    let mut head = HeadState::read(&repo)?;
    if let HeadState::Branch { name: current, target: None } = &head
        && refs::packed_in_place_of(&repo, &branch_ref(current))?.contains(&branch_ref(name))
    {
        // HEAD names this very branch in other capitals, and so leads nowhere: it gets the stored name, and all else stays
        let mut hooks = HookSet::locate(git, &repo, OP)?;
        hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
        point_unborn_head(&repo, &mut hooks, &head, name, OP, cancel)?;
        head = HeadState::read(&repo)?;
    }
    if matches!(target, Target::Local { .. }) {
        if matches!(&head, HeadState::Branch { name: current, .. } if current == name) {
            // Git says "Already on", and still writes the reflog entry, tells the hooks and clears what a finished
            // switch clears
            return stay_on_branch(git, location, &repo, &head, name, progress, cancel, round);
        }
        let uses = branch_uses(&repo, name, false, UsesOf::Head)?;
        if !uses.is_empty() {
            return Err(branch_in_use_error(&uses, name, BranchVerb::Switch));
        }
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
    let new_commit = repo.find_commit(target_id).map_err(|e| super::fatal(&e))?;
    let old_commit = head.commit().and_then(|id| repo.find_commit(id).ok());
    let both: Vec<Oid> =
        [Some(&new_commit), old_commit.as_ref()].into_iter().flatten().map(|commit| commit.tree_id()).collect();
    kept_trees::read_ahead(&repo, &both);
    let new_tree = kept_trees::check(&repo, new_commit.tree_id()).map_err(|e| super::fatal(&e))?;
    let old_tree = old_commit.as_ref().and_then(|commit| kept_trees::check(&repo, commit.tree_id()).ok());
    let changes: Vec<Change> = checkout_guards::changes_of(&repo, old_tree, new_tree, "switch branches")?;
    drop((new_commit, old_commit));
    mark("trees compared");
    let request = MoveRequest {
        git,
        location,
        operation: OP,
        wording: Wording::SWITCH,
        changes: &changes,
        reading: crate::lfs::store::Reading::new(cancel),
    };
    // the proof, a first time before anything is announced or locked: a refusal here costs nothing, and its token is
    // used again when the index under the lock is what it saw
    // (it may end here with a list of large files to download: the switch then begins again)
    let config = repo.config()?;
    let reference = branch_ref(name);
    let from = bring::From {
        commit: target_id,
        reference: Some(&reference),
        remote: remote_of(&config, &target, name),
        stays: bring::NOTHING,
    };
    // (not in a sparse checkout: which files are there after all is known only from the index that the lock's owner reads)
    // (nor after a switch to it that stopped: files that were cut off go first, which is done under the locks)
    let stopped = super::stopped_switch::is_to(&repo, name);
    let told = if stopped { super::stopped_switch::find(git, &repo, cancel)? } else { None };
    let (first, seen) = match stopped || sparse_move::is_on(&repo, OP)? {
        true => (None, None),
        false => {
            let seen = SeenIndex::read(&repo, OP)?;
            let first = bring::prove(&request, &repo, seen.index(), &from, round)
                .map_err(|error| super::stopped_switch::explained(git, &repo, name, error))?;
            mark("move proved");
            (Some(first), Some(seen))
        }
    };
    cancel.check()?;

    // The owner file comes before any lock: a switch of ours that was killed leaves HEAD.lock and index.lock, which are
    // removed here only when they are provably that switch's own (see `lock_owner`); a live owner is never disturbed.
    let mut owner = SwitchOwner::claim(repo.path(), OP)?;

    // HEAD is locked first and checked: from here on nobody can move it, and a failure to move it later is not a surprise.
    let lock = HeadLock::take(&repo, OP)?;
    owner.locked_head(lock.lock_file())?;
    lock.verify(&head)?;
    let head_line = symbolic_line(Format::of_id(target_id), name);
    let mut lines: Vec<Vec<u8>> = Vec::new();
    if let Target::Remote { id, .. } = &target {
        lines.push(transaction_line(Format::of_id(*id), None, Some(*id), &branch_ref(name)));
    }
    lines.push(head_line);
    prepared_all(&mut hooks, &lines, cancel)?;
    let stop = |hooks: &mut HookSet, error: anyhow::Error| -> anyhow::Error {
        all_ended(hooks, "aborted", &lines);
        error
    };
    if let Err(error) = cancel.check() {
        return Err(stop(&mut hooks, error.into()));
    }

    // the move happens under the index lock, which is taken now, with the index read after it (or shown to be the same)
    let txn = match IndexTxn::begin_in(&repo, OP, seen) {
        Ok(txn) => txn,
        Err(error) => return Err(stop(&mut hooks, error)),
    };
    if let Err(error) = owner.locked_index(&repo.path().join("index.lock")) {
        return Err(stop(&mut hooks, error));
    }
    // directly before the move, under the lock, the proof that counts: the first one when the index is what it saw
    let mut txn = txn;
    if stopped && let Err(error) = super::stopped_switch::remove_cut_files(git, &txn.repo, &txn.index, cancel) {
        return Err(stop(&mut hooks, error));
    }
    // (in a sparse checkout also what goes and comes with the patterns)
    let border = match Border::plan(&txn, &changes, &Conflicts::nothing_is_merged(), OP) {
        Ok(border) => border,
        Err(error) => return Err(stop(&mut hooks, error)),
    };
    let token = match first.filter(|first| border.is_none() && first.still_valid(&txn.index)) {
        Some(first) => first,
        None => match match &border {
            Some(border) => bring::prove_across(&request, &txn.repo, &txn.index, border, &from, round),
            None if stopped => bring::prove(&request, &txn.repo, &txn.index, &from, round)
                .map_err(|error| super::stopped_switch::explained_by(told.as_ref(), name, error)),
            None => worktree_guard::prove_move(&request, &txn.repo, &txn.index),
        } {
            Ok(token) => token,
            Err(error) => return Err(stop(&mut hooks, error)),
        },
    };
    // The branch of a remote-only name is made before any file changes, so that a refusal or a failure of the move
    // takes it back and a second switch has nothing left to do but the files.
    // (a configuration that cannot be read stops the call before that)
    if let Err(error) = config_text::read_text(&location.common_directory.join("config")) {
        return Err(stop(&mut hooks, error));
    }
    let mut written = None;
    let mut made_branch = false;
    if let Target::Remote { id, tracking_ref, follows } = &target {
        let made = (|| -> Result<()> {
            super::failpoint("switch:branch-ref")
                .map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
            let message = format!("branch: Created from {tracking_ref}");
            lock.update(&repo, &Batch::new(OP, &who, &message).set(&branch_ref(name), *id, None))?;
            made_branch = true;
            super::failpoint("switch:upstream")
                .map_err(|e| git_error(format!("fatal: cannot write config: {e}"), 128))?;
            if let Some(follows) = follows {
                written = Some(config_text::Written::upstream(&location.common_directory, OP, name, follows)?);
            }
            Ok(())
        })();
        if let Err(error) = made {
            let left = match made_branch {
                true => take_back_branch(&repo, name, *id, written.as_ref(), OP),
                false => Vec::new(),
            };
            return Err(config_text::with_left(stop(&mut hooks, error), &left));
        }
    }
    let take_back = || match made_branch {
        true => take_back_branch(&repo, name, target_id, written.as_ref(), OP),
        false => Vec::new(),
    };
    let old_label = head.reflog_name();
    let git_dir = repo.path().to_path_buf();
    let halfway = |cause: String| -> anyhow::Error {
        super::partial_error(
            OP,
            format!(
                "Some files already belong to '{name}', but the branch you are on ('{old_label}') and the saved \
                 index were not changed. Cause: {cause}. Fix that and switch again: the files that were written are \
                 accepted when they hold what the branch says. {FINISH}"
            ),
        )
    };
    let files_done = files_done(progress, token.can_cancel());
    mark("plan checked");
    // Git refreshes the index before a switch, while the files and the attributes are still those of the branch being left:
    // what is found clean there stays clean, also when the new branch's attributes no longer explain the file's line ends.
    let replaced = touched(&changes, border.as_ref());
    if let Err(error) = super::refresh::refresh_index(&mut txn, git, OP, replaced) {
        let left = take_back();
        let cause =
            format!("fatal: the index could not be compared with the files ({}); nothing was changed", error.message());
        return Err(config_text::with_left(stop(&mut hooks, git_error(cause, 128)), &left));
    }
    mark("index refreshed");
    let outside = border.as_ref().map(Border::outside).unwrap_or_default();
    let applied = match txn
        .move_files(token.of_switch(name).with_outside(outside), progress.map(|_| &files_done as &dyn Fn(usize, usize)))
    {
        Ok(applied) => applied,
        Err(stopped) => {
            let left = take_back();
            let error = if stopped.changed {
                halfway(stopped.cause)
            } else {
                stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128))
            };
            return Err(config_text::with_left(stop(&mut hooks, error), &left));
        }
    };
    mark("files moved");
    // The refresh left the paths of the move out; the write has just filled the entries of the files it made.
    txn.mark_fresh(applied.written.iter().cloned());
    if let Some(border) = &border
        && let Err(error) = border.settle(&mut txn)
    {
        let left = take_back();
        worktree_writer::record_written(&git_dir, &applied.written);
        let error = halfway(format!("the index could not be changed ({})", error.message()));
        return Err(config_text::with_left(stop(&mut hooks, error), &left));
    }
    txn.remember_trees_of(target_id);
    let rewritten = match txn.commit_if_changed() {
        Ok(rewritten) => rewritten,
        Err(error) => {
            let left = take_back();
            worktree_writer::record_written(&git_dir, &applied.written);
            let error = halfway(format!("the index could not be saved ({})", error.message()));
            return Err(config_text::with_left(stop(&mut hooks, error), &left));
        }
    };
    if rewritten {
        let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new());
    }

    // the branch (when it is made from a remote one), then HEAD; the files are the target's from here on
    let moved_to = |cause: String| -> anyhow::Error {
        super::partial_error(
            OP,
            format!(
                "The files and the index are now those of '{name}', but HEAD still names '{old_label}'. Cause: {cause}. \
                 Switch again to finish. {FINISH}"
            ),
        )
    };
    if matches!(target, Target::Remote { .. }) {
        ended(&mut hooks, "committed", &lines[0]);
    }
    let message = format!("checkout: moving from {old_label} to {name}");
    let entry =
        LogEntry { old: head.commit().unwrap_or(zero_beside(target_id)), new: target_id, who: &who, message: &message };
    let moved = super::failpoint("switch:head")
        .map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))
        .and_then(|()| lock.write_symref(name, Some(entry)));
    if let Err(error) = moved {
        return Err(stop(&mut hooks, moved_to(error.to_string())));
    }
    // (while HEAD names the old branch the files are still in the wrong place)
    worktree_writer::forget_record(&git_dir);
    ended(&mut hooks, "committed", lines.last().expect("the HEAD line"));
    let mut kept_notices = applied.notices;
    kept_notices.extend(request.reading.notices());
    kept_notices.extend(leave_branch_state(git, &repo, &mut hooks, cancel));
    kept_notices.extend(super::submodules_left::notes(&repo, &changes));
    let _ = hooks.run(
        "post-checkout",
        &[head.commit().unwrap_or(zero_beside(target_id)).to_string(), target_id.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    Ok(kept_notices)
}

// ----------------------------------------------------------------------------------- an interrupted rename

/// A rename of `x` to `x/y` (or back) that stopped between removing the old name and moving HEAD: the process died, or
/// the power went. What the repository holds then is the branch under a temporary name (`sgd-renaming-...`), maybe the
/// new name, the old name's reflog in a file of its own, and `HEAD.lock` and `config.lock` that nobody will remove.
/// [`interrupted_rename`] finds this when a repository is opened; [`finish_interrupted_rename`] finishes the rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptedRename {
    pub old: String,
    pub new: String,
    /// The branch's commit.
    pub tip: String,
    /// The temporary name, as a full reference.
    pub temporary: String,
    /// The old name no longer exists: the rename must be finished, not just cleaned up.
    pub old_is_gone: bool,
    /// The new name exists already.
    pub new_exists: bool,
    /// Lock files (relative to the common Git folder) that finishing removes: older than the temporary name, so they
    /// belong to the rename that died.
    pub stale_locks: Vec<PathBuf>,
}

impl std::fmt::Display for InterruptedRename {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Renaming the branch '{}' to '{}' was interrupted. {}",
            self.old,
            self.new,
            if self.old_is_gone {
                "The branch is kept safe under a temporary name; finishing the rename makes it '".to_string()
                    + &self.new
                    + "'."
            } else {
                "The old name is still there; cleaning up removes what the interrupted rename left.".to_string()
            }
        )
    }
}

/// The folder of the main worktree's HEAD and those of the linked ones (whose names are bytes).
fn admin_folders(repo: &Repository) -> Vec<PathBuf> {
    let common = repo.commondir().to_path_buf();
    let mut out = vec![common.clone()];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                out.push(entry.path());
            }
        }
    }
    out
}

/// The interrupted rename of the repository at `location`, if there is one. Call it while no write runs in this
/// repository (a rename that is running has a live owner and is skipped, but the caller's own process is not asked).
/// An error when one is there whose reflog, which says what was renamed, cannot be read.
pub fn interrupted_rename(location: &RepositoryLocation) -> Result<Option<InterruptedRename>> {
    let Ok(repo) = Repository::open(&location.git_directory) else { return Ok(None) };
    let mut unreadable = None;
    let common = repo.commondir().to_path_buf();
    let names: Vec<String> = repo
        .references_glob("refs/heads/sgd-renaming-*")
        .map_err(|error| super::fatal(&error))?
        .flatten()
        .filter_map(|reference| reference.name().ok().map(str::to_string))
        .collect();
    for temporary in names {
        let Some(owner) = temporary
            .strip_prefix("refs/heads/sgd-renaming-")
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if owner != std::process::id() && worktree_writer::process_alive(owner) {
            continue;
        }
        let Some(tip) = repo.find_reference(&temporary).ok().and_then(|r| r.target()) else { continue };
        let log = log_file(&common, &temporary);
        let text = match crate::held_file::read(&log) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                let error =
                    format!("fatal: an interrupted rename left {temporary}, and its reflog cannot be read: {e}");
                unreadable.get_or_insert(git_error(error, 128));
                continue;
            }
        };
        // The committer's name before the tab is bytes; the message names two branches, so it must be text.
        let last = text.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
        let Some(tab) = last.iter().position(|byte| *byte == b'\t') else { continue };
        let Ok(message) = std::str::from_utf8(&last[tab + 1..]) else { continue };
        let Some((old, new)) =
            message.strip_prefix("Branch: renamed refs/heads/").and_then(|rest| rest.split_once(" to refs/heads/"))
        else {
            continue;
        };
        let born = std::fs::metadata(&log).and_then(|m| m.modified()).ok();
        let older = |path: &Path| match (std::fs::metadata(path).and_then(|m| m.modified()), born) {
            (Ok(lock), Some(born)) => lock <= born + std::time::Duration::from_secs(2),
            _ => false,
        };
        let mut stale_locks = Vec::new();
        for admin in admin_folders(&repo) {
            let head = crate::ref_store::head_text(&admin).unwrap_or_default();
            let lock = admin.join(files::HEAD_LOCK);
            if head.trim() == format!("ref: refs/heads/{old}") && super::left_name::is_held(&lock) && older(&lock) {
                stale_locks.push(lock.strip_prefix(&common).map_or_else(|_| lock.clone(), Path::to_path_buf));
            }
        }
        if super::left_name::is_held(&common.join("config.lock")) && older(&common.join("config.lock")) {
            stale_locks.push(PathBuf::from("config.lock"));
        }
        return Ok(Some(InterruptedRename {
            old: old.to_string(),
            new: new.to_string(),
            tip: tip.to_string(),
            temporary,
            old_is_gone: !exists(&repo, old),
            new_exists: exists(&repo, new),
            stale_locks,
        }));
    }
    unreadable.map_or(Ok(None), Err)
}

/// The commit `branch` is at; None when there is no such branch. One that names another reference is an error.
fn commit_of(repo: &Repository, branch: &str) -> Result<Option<Oid>> {
    match repo.find_reference(&branch_ref(branch)) {
        Ok(reference) => reference.target().map(Some).ok_or_else(|| {
            git_error(format!("fatal: '{branch}' names another reference, not a commit; nothing was changed"), 128)
        }),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(super::fatal(&error)),
    }
}

/// The text of a reflog line after the tab.
fn log_message(line: &[u8]) -> &[u8] {
    let tab = line.iter().position(|byte| *byte == b'\t').map_or(line.len(), |at| at + 1);
    line[tab..].trim_ascii_end()
}

/// The reflog a dead rename kept in a file of its own (`StagedLog`): that of the old name and the line of the rename.
struct KeptLog {
    path: PathBuf,
    text: Vec<u8>,
}

impl KeptLog {
    fn find(common: &Path, temporary: &str, message: &str) -> Result<Option<KeptLog>> {
        let prefix = format!("sgd-reflog-{}-", temporary.rsplit('-').nth(1).unwrap_or(""));
        for entry in std::fs::read_dir(common.join("logs")).into_iter().flatten().flatten() {
            if !entry.file_name().to_str().is_some_and(|name| name.starts_with(&prefix)) {
                continue;
            }
            let path = entry.path();
            let text = crate::held_file::read(&path).map_err(|error| {
                git_error(
                    format!("fatal: the reflog {} cannot be read: {error}; nothing was changed", path.display()),
                    128,
                )
            })?;
            // (another rename of a process with this number can have left one, too)
            let last = text.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
            if log_message(last) == message.as_bytes() {
                return Ok(Some(KeptLog { path, text }));
            }
        }
        Ok(None)
    }

    /// Without the line of the rename: the reflog as the old name had it.
    fn of_old_name(mut self) -> KeptLog {
        let end = self.text.trim_ascii_end().iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
        self.text.truncate(end);
        self
    }

    /// Makes it the reflog `target` of a branch the caller has locked. A reflog that the dead rename began (its first line
    /// is the rename's) keeps the lines that came after; one that somebody else began is not touched, the file stays, and
    /// the answer says where it is.
    fn install(self, target: &Path, branch: &str, message: &str) -> Result<Option<String>> {
        let there = match crate::held_file::read(target) {
            Ok(there) => there,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(git_error(format!("fatal: cannot read the reflog of '{branch}': {error}"), 128)),
        };
        let unwritten = |error: std::io::Error| {
            git_error(format!("fatal: cannot write the reflog of '{branch}': {error}; the old one is kept"), 128)
        };
        let gone = |path: &Path| std::fs::remove_file(path).map_err(unwritten);
        if !there.is_empty() && there.starts_with(&self.text) {
            return gone(&self.path).map(|()| None);
        }
        let first = there.iter().position(|byte| *byte == b'\n').map_or(there.len(), |at| at + 1);
        if !there.is_empty() && log_message(&there[..first]) != message.as_bytes() {
            return Ok(Some(format!(
                "'{branch}' has a history of its own, which was left as it is; the reflog from before the rename is in {}.",
                self.path.display()
            )));
        }
        if let Some(parent) = target.parent() {
            super::sharing::create_folders(parent).map_err(unwritten)?;
        }
        // beside the kept one, which stays until the whole text is in place
        let whole = self.path.with_extension("whole");
        super::sharing::write(&whole, &[&self.text, &there[first..]].concat()).map_err(|error| {
            let _ = std::fs::remove_file(&whole);
            unwritten(error)
        })?;
        super::index_txn::rename_with_retry(&whole, target, std::time::Duration::from_millis(300))
            .map_err(|error| super::fatal(&error))?;
        gone(&self.path).map(|()| None)
    }
}

/// Finishes an interrupted rename: the new name (with the old name's reflog), the branch's settings, every HEAD that
/// named the old branch, then the temporary name goes and the stale locks with it. When the old name is still there the
/// rename had not begun: only the leftovers are removed. Nothing is removed that is not provably the dead rename's: when
/// one of the two names is at another commit than the temporary one, that one may be all that holds it, and nothing is
/// done. The answer is what the person should know (a reflog that was kept in its file).
pub fn finish_interrupted_rename(
    git: &Git,
    location: &RepositoryLocation,
    found: &InterruptedRename,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    const OP: &str = "finish a branch rename";
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    let current = interrupted_rename(location)?
        .filter(|c| c.temporary == found.temporary)
        .ok_or_else(|| git_error("fatal: the rename is no longer interrupted; nothing was changed", 128))?;
    let common = repo.commondir().to_path_buf();
    let tip = super::format_of(&repo)?.parse(&current.tip).map_err(|e| super::fatal(&e))?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let (old, new) = (current.old.as_str(), current.new.as_str());
    let message = format!("Branch: renamed {} to {}", branch_ref(old), branch_ref(new));
    let at_the_same = |branch: &str| -> Result<bool> {
        match commit_of(&repo, branch)? {
            Some(at) if at != tip => Err(git_error(
                format!(
                    "error: the rename of '{old}' to '{new}' was interrupted, and its commit {tip} is under the name {}. \
                     '{branch}' is now at another commit, {at}, so the rename cannot be finished; nothing was changed. \
                     Rename one of them, or delete the one you do not need.",
                    current.temporary
                ),
                1,
            )),
            at => Ok(at.is_some()),
        }
    };
    let (old_is_there, new_is_there) = (at_the_same(old)?, at_the_same(new)?);
    let kept = KeptLog::find(&common, &current.temporary, &message)?;
    // Every lock this needs is free or the dead rename's: another program's stops it here, before the first change.
    let head_of_old = format!("ref: {}", branch_ref(old));
    let heads: Vec<PathBuf> = match old_is_there {
        true => Vec::new(),
        false => admin_folders(&repo)
            .into_iter()
            .filter(|admin| crate::ref_store::head_text(admin).unwrap_or_default().trim() == head_of_old)
            .collect(),
    };
    let mut needed: Vec<PathBuf> = heads.iter().map(|admin| admin.join(files::HEAD_LOCK)).collect();
    if !old_is_there {
        needed.push(common.join("config.lock"));
    }
    needed.push(common.join("packed-refs.lock"));
    let last_ref = branch_ref(if old_is_there { old } else { new });
    for name in [&last_ref, &current.temporary] {
        needed.push(common.join(format!("{name}.lock")));
    }
    for lock in &needed {
        let inside = lock.strip_prefix(&common).unwrap_or(lock);
        if super::left_name::is_held(lock) && !current.stale_locks.iter().any(|stale| stale == inside) {
            return Err(super::lock_error(OP, inside.display().to_string()));
        }
    }
    // the locks of the dead rename (proved older than its temporary name)
    for lock in &current.stale_locks {
        let _ = std::fs::remove_file(common.join(lock));
    }
    // ... and those of HEAD and of the settings are held from here on
    let log_all = repo.config().ok().and_then(|c| c.get_bool("core.logallrefupdates").ok()).unwrap_or(true);
    let mut head_locks = Vec::new();
    for admin in &heads {
        let lock = HeadLock::take_in(admin, OP, log_all)?;
        lock.verify_symref(&branch_ref(old))?;
        head_locks.push((admin, lock));
    }
    let config = if old_is_there { None } else { Some(config_text::ConfigEdit::begin(&common, OP)?) };
    if !old_is_there && !new_is_there {
        make_ref(&repo, &mut hooks, &branch_ref(new), tip, &who, &message, cancel)?;
    }
    // The name that holds the commit from here on is locked until the temporary one is gone, and looked at once more.
    let last = if old_is_there { old } else { new };
    let mut lock = repo.transaction().map_err(|e| super::fatal(&e))?;
    lock.lock_ref(&last_ref).map_err(|e| crate::ref_store::ref_error(OP, &repo, &last_ref, e))?;
    if !at_the_same(last)? {
        return Err(git_error(format!("error: '{last}' is gone; the commit is still under {}", current.temporary), 1));
    }
    let mut notes = Vec::new();
    if let Some(kept) = kept {
        let kept = if old_is_there { kept.of_old_name() } else { kept };
        notes.extend(kept.install(&log_file(&common, &last_ref), last, &message)?);
    }
    if let Some(config) = config
        && let Some(edited) = config_text::rename_branch_sections(config.text(), old, new)
    {
        config.commit(&edited)?;
    }
    for (admin, lock) in head_locks {
        // (the dead rename can have written this line)
        let logged = std::fs::read(admin.join("logs/HEAD")).unwrap_or_default();
        let logged = logged.trim_ascii_end().rsplit(|byte| *byte == b'\n').next().unwrap_or_default();
        if admin.components().eq(repo.path().components()) && log_message(logged) != message.as_bytes() {
            lock.append_log(&LogEntry { old: tip, new: zero_beside(tip), who: &who, message: &message });
        }
        repoint_head(lock, new, zero_beside(tip), tip, &who, &message)?;
    }
    drop_ref(&repo, &mut hooks, &current.temporary, tip, OP, cancel)?;
    Ok(notes)
}
