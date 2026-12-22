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
//! **Create** (`switch --create`): the branch at HEAD, `branch.autoSetupMerge=always` or `inherit` tracking, then HEAD
//! on it. On a repository with no commit yet only HEAD moves, as in Git.
//!
//! **Rename (owner decision 7)** never loses the branch: the new name is created first (create-only, with the old
//! reflog copied byte for byte and Git's rename entry added), then `branch.<old>.*` moves to `branch.<new>.*` (the
//! text of the `[branch "<old>"]` sections, as `git config --rename-section` does), then every worktree that has the
//! old branch checked out gets its HEAD pointed at the new name, and only then is the old name deleted. A failure after
//! the first step leaves both names, and the error says so. A name that is a folder of the other (`x` to `x/y`) goes
//! through a temporary name. Two names that differ only in capitals on a case-insensitive disk are refused (they would
//! be one file). A rebase or bisect in progress on the old name is refused. Before the first commit only HEAD and the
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
use super::commit::{ref_error, transaction_line};
use super::config_text;
use super::guards::{self, BranchVerb, branch_in_use_error, branch_uses};
use super::head::{HeadLock, LogEntry, now_line};
use super::hooks::{HookSet, RefTransaction, Strength};
use super::identity::{self, Ident};
use super::index_txn::IndexTxn;
use super::lock_owner::SwitchOwner;
use super::refs::{self, HeadState};
use super::worktree_guard::{self, MoveRequest, Wording};
use super::worktree_writer;
use crate::object_id::{Format, zero_beside};
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git, model::RepositoryLocation};
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::{Path, PathBuf};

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
    repo.find_reference(&branch_ref(name)).is_ok()
}

fn committer(git: &Git, repo: &Repository) -> Result<Ident> {
    let config = repo.config()?;
    Ok(identity::reflog_committer(git, &config, None))
}

/// Git shows the old value of a symbolic-ref update as zeros, whatever HEAD pointed at.
fn symbolic_line(ids: Format, new_branch: &str) -> Vec<u8> {
    format!("{} ref:refs/heads/{new_branch} HEAD\n", ids.zero_hex()).into_bytes()
}

/// What Git clears after it moves HEAD (`remove_branch_state`): the message and mode of a merge that was never
/// committed, a squash message, the recorded resolutions' pointer and the `AUTO_MERGE` tree. `ORIG_HEAD`, `FETCH_HEAD`
/// and `COMMIT_EDITMSG` stay. A merge, cherry-pick or revert in progress has already stopped the move.
pub(super) fn clear_branch_state(git_dir: &Path) {
    for name in ["MERGE_MSG", "MERGE_MODE", "MERGE_RR", "SQUASH_MSG", "AUTO_MERGE"] {
        let _ = std::fs::remove_file(git_dir.join(name));
    }
}

/// What a person is told about finishing a switch that stopped: the files that were written already show as changes,
/// so the app asks about them first.
const FINISH: &str = "The files already written show as changes, so the dialog about uncommitted changes opens when \
you switch again: choose \"Bring changes\" there to finish.";

/// What Git says when it moves an autostash of a merge to the stash list.
const AUTOSTASH_NOTICE: &str = "Autostash exists; creating a new stash entry. Your changes are safe in the stash. \
You can run \"git stash pop\" or \"git stash drop\" at any time.";

/// `clear_branch_state`, and what else Git's `remove_branch_state` does: a `MERGE_AUTOSTASH` (the stash a merge with
/// `--autostash` made and could not apply again) goes into the stash list as `autostash`, as `git stash store` does,
/// instead of staying for the next commit to apply to the wrong branch. The sentences Git prints are returned.
pub(super) fn leave_branch_state(git: &Git, repo: &Repository) -> Vec<String> {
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
    let current = repo.find_reference("refs/stash").ok().and_then(|r| r.target());
    // `git stash store` makes the log even where the setting would not
    let log = repo.path().join("logs").join("refs").join("stash");
    if let Some(folder) = log.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    if !log.exists() {
        let _ = std::fs::write(&log, b"");
    }
    if identity::update_ref(repo, "refs/stash", id, current, &who, "autostash").is_err() {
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
    if let Err(error) = identity::update_ref(repo, target, tip, None, who, message) {
        ended(hooks, "aborted", &line);
        return Err(ref_error("create a branch", repo, target, error));
    }
    ended(hooks, "committed", &line);
    Ok(())
}

/// Creates the new name of a rename. Git (2.56.1) does not announce it to `reference-transaction`: a rename tells the hook
/// of the old name going away (with the id it had) and, for each HEAD that follows, of the symbolic ref moving.
fn make_ref_quiet(repo: &Repository, target: &str, tip: Oid, who: &Ident, message: &str) -> Result<()> {
    identity::update_ref(repo, target, tip, None, who, message)
        .map_err(|error| ref_error("rename a branch", repo, target, error))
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

fn remove_log(repo: &Repository, full_name: &str) {
    let log = repo.commondir().join("logs").join(full_name);
    let _ = std::fs::remove_file(&log);
    // empty parent folders below logs/refs/heads
    let stop = repo.commondir().join("logs").join("refs").join("heads");
    let mut at = log.parent().map(Path::to_path_buf);
    while let Some(folder) = at {
        if folder == stop || !folder.starts_with(&stop) || std::fs::remove_dir(&folder).is_err() {
            break;
        }
        at = folder.parent().map(Path::to_path_buf);
    }
}

// ------------------------------------------------------------------------------------------------------ settings

fn repository_config(location: &RepositoryLocation) -> Result<git2::Config> {
    git2::Config::open(&location.common_directory.join("config")).map_err(|e| super::fatal(&e))
}

/// `branch.autoSetupMerge`: what `switch --create` writes as the new branch's upstream, from HEAD's branch. `always`
/// tracks the current branch itself (remote `.`); `inherit` copies the current branch's upstream when it has one and
/// otherwise does what `always` does. Nothing for any other value, or without a current branch. With
/// `branch.autoSetupRebase` set, Git would also write `rebase`, which is refused by name.
fn tracking_from_head(repo: &Repository, head: &HeadState) -> Result<Option<(String, String)>> {
    let config = repo.config()?;
    let mode = config.get_string("branch.autosetupmerge").unwrap_or_default().to_ascii_lowercase();
    let HeadState::Branch { name: current, target: Some(_) } = head else { return Ok(None) };
    let upstream = match mode.as_str() {
        "always" => (".".to_string(), branch_ref(current)),
        "inherit" => {
            let remote = config.get_string(&format!("branch.{current}.remote")).ok();
            let merge = config.get_string(&format!("branch.{current}.merge")).ok();
            match (remote, merge) {
                (Some(remote), Some(merge)) => (remote, merge),
                // Git warns "asked to inherit tracking from '<branch>', but no remote is set" and sets nothing
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    refuse_auto_rebase(&config, "create a branch")?;
    Ok(Some(upstream))
}

fn refuse_auto_rebase(config: &git2::Config, operation: &str) -> Result<()> {
    if let Ok(value) = config.get_string("branch.autosetuprebase")
        && !value.eq_ignore_ascii_case("never")
    {
        return Err(unsupported_error(
            operation.to_string(),
            format!(
                "branch.autoSetupRebase is {value}, so Git would also set branch.<name>.rebase; that is not done yet"
            ),
        ));
    }
    Ok(())
}

fn set_upstream(location: &RepositoryLocation, name: &str, remote: &str, merge: &str) -> Result<()> {
    let mut config = repository_config(location)?;
    config.set_str(&format!("branch.{name}.remote"), remote).map_err(|e| super::fatal(&e))?;
    config.set_str(&format!("branch.{name}.merge"), merge).map_err(|e| super::fatal(&e))?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ create

/// Takes back a branch this call made a moment ago (nothing else points at it): the ref and its reflog, and the
/// branch's settings, which go back to the exact text they had (a branch of this name may have left some).
fn take_back_branch(
    repo: &Repository,
    location: &RepositoryLocation,
    name: &str,
    tip: Oid,
    before_config: &Option<String>,
    operation: &str,
) {
    let target = branch_ref(name);
    if repo.find_reference(&target).ok().and_then(|r| r.target()) == Some(tip) {
        let _ = refs::delete_ref(repo, &target, tip, operation);
        remove_log(repo, &target);
    }
    let _ = config_text::edit_config(&location.common_directory, operation, |text| {
        let Some(before) = before_config else { return config_text::remove_branch_sections(text, name) };
        // only this branch's sections differ from before: put the old file back as it was
        let ours_only = config_text::remove_branch_sections(text, name).unwrap_or_else(|| text.to_string())
            == config_text::remove_branch_sections(before, name).unwrap_or_else(|| before.clone());
        if ours_only {
            (text != before).then(|| before.clone())
        } else {
            config_text::remove_branch_sections(text, name)
        }
    });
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
    if let Ok(mut inside) = repo.references_glob(&format!("{target}/*"))
        && let Some(Ok(first)) = inside.next()
    {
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
    guards::refuse_state_for_switch(&repo)?;
    guards::refuse_valueless(&repo.config()?, OP, &["branch.autosetupmerge", "branch.autosetuprebase"])?;
    if exists(&repo, name) {
        return Err(git_error(format!("fatal: a branch named '{name}' already exists"), 128));
    }
    refuse_name_conflict(&repo, name)?;
    let head = HeadState::read(&repo)?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
    let Some(tip) = head.commit() else {
        return create_on_unborn_head(&repo, &mut hooks, &head, name, cancel);
    };
    let tracking = tracking_from_head(&repo, &head)?;
    let target = branch_ref(name);
    let lock = HeadLock::take(&repo, OP)?;
    lock.verify(&head)?;

    // the settings as they are now: what the undo puts back, byte for byte (a branch of this name may have left some)
    let before_config = std::fs::read_to_string(location.common_directory.join("config")).ok();
    super::failpoint("create:ref").map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
    make_ref(&repo, &mut hooks, &target, tip, &who, "branch: Created from HEAD", cancel)?;
    let undo = |repo: &Repository| take_back_branch(repo, location, name, tip, &before_config, OP);
    if let Some((remote, merge)) = &tracking {
        let set = super::failpoint("create:upstream")
            .map_err(|e| git_error(format!("fatal: cannot write config: {e}"), 128))
            .and_then(|()| set_upstream(location, name, remote, merge));
        if let Err(error) = set {
            undo(&repo);
            return Err(error);
        }
    }

    let line = symbolic_line(Format::of_id(tip), name);
    let message = format!("checkout: moving from {} to {name}", head.reflog_name());
    if let Err(error) = prepared(&mut hooks, &line, cancel) {
        undo(&repo);
        return Err(error);
    }
    let moved = super::failpoint("create:head")
        .map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))
        .and_then(|()| lock.write_symref(name, Some(LogEntry { old: tip, new: tip, who: &who, message: &message })));
    if let Err(error) = moved {
        ended(&mut hooks, "aborted", &line);
        undo(&repo);
        return Err(error);
    }
    ended(&mut hooks, "committed", &line);
    leave_branch_state(git, &repo);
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
fn create_on_unborn_head(
    repo: &Repository,
    hooks: &mut HookSet,
    head: &HeadState,
    name: &str,
    cancel: &Cancel,
) -> Result<()> {
    let lock = HeadLock::take(repo, "create a branch")?;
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

fn upstream_of(repo: &Repository, name: &str) -> Option<Oid> {
    let branch = repo.find_branch(name, git2::BranchType::Local).ok()?;
    let upstream = branch.upstream().ok()?;
    upstream.get().target()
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
    let reference = repo
        .find_reference(&branch_ref(name))
        .map_err(|_| git_error(format!("error: branch '{name}' not found"), 1))?;
    let Some(tip) = reference.target() else {
        return Err(git_error(format!("error: branch '{name}' not found"), 1));
    };
    drop(reference);
    let uses = branch_uses(&repo, name, true);
    if !uses.is_empty() {
        return Err(branch_in_use_error(&uses, name, BranchVerb::Delete));
    }
    if !force {
        let reference_tip = upstream_of(&repo, name).or_else(|| HeadState::read(&repo).ok().and_then(|h| h.commit()));
        let merged = match reference_tip {
            Some(base) => base == tip || repo.graph_descendant_of(base, tip).unwrap_or(false),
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
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    // the settings are read and `config.lock` taken before the branch goes: a config that cannot be edited stops the
    // delete with nothing changed, and nobody can change it between the two steps
    let config = config_text::ConfigEdit::begin(&location.common_directory, OP)?;
    let without = config_text::remove_branch_sections(config.text(), name);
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
fn repoint_head(lock: HeadLock, new: &str, tip: Oid, who: &Ident, message: &str) -> Result<()> {
    super::failpoint("rename:head").map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))?;
    // Git re-points each HEAD with a symbolic-ref update whose old value is unknown: zeros in every worktree's log
    lock.write_symref(new, Some(LogEntry { old: zero_beside(tip), new: tip, who, message }))
}

fn fold(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// One name is a folder of the other (`x` and `x/y`): both cannot be loose files at once.
fn names_conflict(a: &str, b: &str) -> bool {
    a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// A reflog written to a file of its own before any ref changes, and moved into place when its ref exists. Dropped
/// normally it removes itself; after a failure that left it as the only copy of a reflog, `keep` leaves it, and a
/// process that dies leaves it too.
struct StagedLog {
    path: PathBuf,
    keep: bool,
}

impl Drop for StagedLog {
    fn drop(&mut self) {
        if !self.keep && !std::thread::panicking() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl StagedLog {
    fn write(common: &Path, text: &[u8]) -> Result<StagedLog> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let folder = common.join("logs");
        let path = folder.join(format!(
            "sgd-reflog-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let io =
            |e: std::io::Error| git_error(format!("fatal: cannot write the reflog: {e}; nothing was changed"), 128);
        super::failpoint("rename:stage-log").map_err(io)?;
        std::fs::create_dir_all(&folder).map_err(io)?;
        std::fs::write(&path, text).map_err(io)?;
        Ok(StagedLog { path, keep: false })
    }

    /// Moves it to `final_path`, replacing what is there.
    fn install(&mut self, final_path: &Path) -> std::io::Result<()> {
        super::failpoint("rename:install-log")?;
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        super::index_txn::rename_with_retry(&self.path, final_path, std::time::Duration::from_millis(300))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.keep = true; // it is the reflog now, and no longer ours to remove
        Ok(())
    }
}

/// `git branch --move <old> <new>`. See the module documentation for the order and the failure rules.
pub fn rename_branch(git: &Git, location: &RepositoryLocation, old: &str, new: &str, cancel: &Cancel) -> Result<()> {
    const OP: &str = "rename a branch";
    cancel.check()?;
    validate(new)?;
    let repo = super::open_for_write(git, location, OP)?;
    let head = HeadState::read(&repo)?;
    let old_ref = repo.find_reference(&branch_ref(old)).ok();
    let Some(tip) = old_ref.as_ref().and_then(|r| r.target()) else {
        return rename_unborn(git, location, &repo, &head, old, new, cancel);
    };
    drop(old_ref);
    if old == new {
        return Ok(());
    }
    if old != new && fold(old) == fold(new) && refs::disk_ignores_case(repo.commondir()) {
        return Err(unsupported_error(
            OP,
            format!(
                "'{old}' and '{new}' differ only in capitals, and this file system treats them as one file, so the \
                 new name cannot be created beside the old one; rename the branch to another name first. Nothing was changed"
            ),
        ));
    }
    if exists(&repo, new) {
        return Err(git_error(format!("fatal: a branch named '{new}' already exists"), 128));
    }
    let uses = branch_uses(&repo, old, true);
    if let Some(other) = uses.iter().find(|u| u.reason != "checked out") {
        return Err(unsupported_error(
            OP,
            format!("{} has a {} on it; finish or abort that first", other.place, other.reason),
        ));
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let message = format!("Branch: renamed {} to {}", branch_ref(old), branch_ref(new));
    let (old_ref_name, new_ref) = (branch_ref(old), branch_ref(new));
    let log_all = repo.config().ok().and_then(|c| c.get_bool("core.logallrefupdates").ok()).unwrap_or(true);

    // 0. Everything that can be refused is refused before a ref changes: the HEAD of every worktree that has the old
    // name (each lock held until its HEAD is moved), `config.lock`, the new settings, the old reflog (one that cannot
    // be read stops the rename; one that does not exist is empty) and the new reflog in a file of its own.
    let mut head_locks: Vec<(HeadLock, bool)> = Vec::new();
    for used in uses.iter().filter(|u| u.reason == "checked out") {
        let admin = admin_folder(&repo, &used.place);
        let lock = HeadLock::take_in(&admin, OP, log_all)?;
        lock.verify_symref(&old_ref_name)?;
        head_locks.push((lock, admin.components().eq(repo.path().components())));
    }
    super::failpoint("rename:config-lock")
        .map_err(|e| git_error(format!("fatal: unable to create config.lock: {e}"), 128))?;
    let config = config_text::ConfigEdit::begin(&location.common_directory, OP)?;
    let new_config = config_text::rename_branch_sections(config.text(), old, new);
    let old_log_path = repo.commondir().join("logs").join(&old_ref_name);
    let old_log: Vec<u8> = match std::fs::read(&old_log_path) {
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
    let mut staged = StagedLog::write(repo.commondir(), &text)?;
    cancel.check()?;

    let new_log = repo.commondir().join("logs").join(&new_ref);
    let conflict = names_conflict(old, new);
    // what the caller is told when a step after the first ref change fails: what is really there
    let mut old_gone = false;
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
        match rename_through_a_temporary_name(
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
        ) {
            Ok(()) => old_gone = true,
            Err(error) => return Err(error),
        }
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
    if let Some(edited) = new_config {
        let committed = super::failpoint("rename:config")
            .map_err(|e| git_error(format!("fatal: cannot write config.lock: {e}"), 128))
            .and_then(|()| config.commit(&edited));
        if let Err(error) = committed {
            if !old_gone {
                return Err(if undo_new(&repo) { error } else { report(false, "its settings could not be copied") });
            }
            problems.push(format!("its settings could not be copied ({error})"));
        }
    } else {
        drop(config);
    }

    // 4. the old name, only if it is still where it was (already gone when a temporary name was used)
    if !conflict
        && let Err(error) = super::failpoint("rename:old-ref")
            .map_err(|e| git_error(format!("fatal: cannot remove a ref: {e}"), 128))
            .and_then(|()| drop_ref_announcing(&repo, &mut hooks, &old_ref_name, tip, OP, cancel, true))
    {
        return Err(report(false, &format!("the old name could not be removed ({error})")));
    }
    // 3. Git then moves the symbolic HEAD of each working folder that had the branch, after the ref itself was renamed:
    // one transaction each, with no old value, announced before the write. A hook that refuses `preparing` or `prepared`
    // stops here with the branch renamed and that HEAD (and the ones after it) still naming the old name, as it does in
    // Git (the lock of each HEAD was taken before anything changed, so what is refused is only the hook).
    let moved = format!("{} ref:{} HEAD\n", zero_beside(tip), new_ref);
    // The worktree Git runs in also logs the removal of the old name on its HEAD, with the removal itself (so it is there
    // even when a hook refuses the HEAD move that follows).
    for (lock, is_own) in &head_locks {
        if *is_own {
            lock.append_log(&LogEntry { old: tip, new: zero_beside(tip), who: &who, message: &message });
        }
    }
    for (lock, _) in head_locks {
        prepared(&mut hooks, moved.as_bytes(), cancel)?;
        match repoint_head(lock, new, tip, &who, &message) {
            Ok(()) => ended(&mut hooks, "committed", moved.as_bytes()),
            Err(error) => {
                ended(&mut hooks, "aborted", moved.as_bytes());
                problems.push(format!("the HEAD of a working folder could not be moved to it ({error})"));
            }
        }
    }
    if !problems.is_empty() {
        return Err(report(true, &problems.join("; ")));
    }
    Ok(())
}

/// `x` to `x/y` (or back): the loose ref of one is a file where the other needs a folder. The branch is kept as a
/// temporary name while the old name goes and the new one is made, then the temporary name goes. Once the old name is
/// gone the new one is never deleted again, whatever fails.
#[allow(clippy::too_many_arguments)]
fn rename_through_a_temporary_name(
    repo: &Repository,
    hooks: &mut HookSet,
    old: &str,
    new: &str,
    tip: Oid,
    who: &Ident,
    old_log: &[u8],
    message: &str,
    staged: &mut StagedLog,
    cancel: &Cancel,
) -> Result<()> {
    const OP: &str = "rename a branch";
    let temporary = (0..)
        .map(|n| format!("refs/heads/sgd-renaming-{}-{n}", std::process::id()))
        .find(|name| repo.find_reference(name).is_err())
        .expect("an unused name");
    super::failpoint("rename:temporary-ref").map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
    identity::update_ref(repo, &temporary, tip, None, who, message).map_err(|e| ref_error(OP, repo, &temporary, e))?;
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
        let back = identity::update_ref(repo, &old_ref, tip, None, who, message)
            .map_err(|e| e.message().to_string())
            .and_then(|()| {
                let log = repo.commondir().join("logs").join(&old_ref);
                log.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&log, old_log))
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
    drop_temporary(repo);
    Ok(())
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
    let mut hooks = HookSet::locate(git, repo);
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
        remote: String,
        merge: String,
    },
}

impl Target {
    fn id(&self) -> Oid {
        match self {
            Target::Local { id } | Target::Remote { id, .. } => *id,
        }
    }
}

fn resolve_target(repo: &Repository, name: &str) -> Result<Target> {
    const OP: &str = "switch branches";
    if let Some(id) = repo.find_reference(&branch_ref(name)).ok().and_then(|r| r.target()) {
        return Ok(Target::Local { id });
    }
    let invalid = || git_error(format!("fatal: invalid reference: {name}"), 128);
    let config = repo.config()?;
    if config.get_bool("checkout.guess") == Ok(false) {
        return Err(invalid());
    }
    let remotes = repo.remotes().map_err(|e| super::fatal(&e))?;
    let mut candidates: Vec<(String, Oid)> = Vec::new();
    for remote in (0..remotes.len()).filter_map(|at| remotes.get(at).ok().flatten()) {
        let tracking = format!("refs/remotes/{remote}/{name}");
        if let Some(id) = repo.find_reference(&tracking).ok().and_then(|r| r.target()) {
            candidates.push((remote.to_string(), id));
        }
    }
    let (remote, id) = match candidates.len() {
        0 => return Err(invalid()),
        1 => candidates.remove(0),
        n => {
            let preferred = config.get_string("checkout.defaultremote").ok();
            match candidates.iter().find(|(remote, _)| Some(remote) == preferred.as_ref()) {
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
    let tracking_ref = format!("refs/remotes/{remote}/{name}");
    // which branch of the remote it follows: the remote's own fetch rule says
    let mut merge = None;
    if let Ok(found) = repo.find_remote(&remote) {
        for spec in found.refspecs() {
            let (Ok(src), Ok(dst)) = (spec.src(), spec.dst()) else { continue };
            if let (Some(src_prefix), Some(dst_prefix)) = (src.strip_suffix('*'), dst.strip_suffix('*'))
                && let Some(rest) = tracking_ref.strip_prefix(dst_prefix)
            {
                merge = Some(format!("{src_prefix}{rest}"));
                break;
            }
        }
    }
    let Some(merge) = merge else {
        return Err(unsupported_error(
            OP,
            format!("the fetch rules of the remote '{remote}' do not say which of its branches '{name}' follows"),
        ));
    };
    refuse_auto_rebase(&config, OP)?;
    Ok(Target::Remote { id, tracking_ref, remote, merge })
}

/// `git switch -- <name>`.
pub fn switch_branch(git: &Git, location: &RepositoryLocation, name: &str, cancel: &Cancel) -> Result<()> {
    switch_branch_with_notices(git, location, name, cancel).map(|_| ())
}

/// A switch to the branch HEAD is on: nothing moves, but Git writes `checkout: moving from <name> to <name>` to the
/// reflog of HEAD, announces the update, runs `post-checkout` and clears the merge state.
fn stay_on_branch(git: &Git, repo: &Repository, head: &HeadState, name: &str, cancel: &Cancel) -> Result<()> {
    const OP: &str = "switch branches";
    let Some(tip) = head.commit() else {
        leave_branch_state(git, repo);
        return Ok(());
    };
    let who = committer(git, repo)?;
    let mut hooks = HookSet::locate(git, repo);
    hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
    let lock = HeadLock::take(repo, OP)?;
    lock.verify(head)?;
    let line = symbolic_line(Format::of_id(tip), name);
    prepared(&mut hooks, &line, cancel)?;
    let message = format!("checkout: moving from {name} to {name}");
    if let Err(error) = lock.write_symref(name, Some(LogEntry { old: tip, new: tip, who: &who, message: &message })) {
        ended(&mut hooks, "aborted", &line);
        return Err(error);
    }
    ended(&mut hooks, "committed", &line);
    leave_branch_state(git, repo);
    let _ = hooks.run(
        "post-checkout",
        &[tip.to_string(), tip.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    Ok(())
}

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
    const OP: &str = "switch branches";
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    guards::refuse_sparse_checkout(&repo, OP)?;
    guards::refuse_state_for_switch(&repo)?;
    guards::refuse_valueless(
        &repo.config()?,
        OP,
        &["checkout.guess", "checkout.defaultremote", "branch.autosetuprebase"],
    )?;
    let target = resolve_target(&repo, name)?;
    let target_id = target.id();
    let head = HeadState::read(&repo)?;
    if matches!(target, Target::Local { .. }) {
        if matches!(&head, HeadState::Branch { name: current, .. } if current == name) {
            // Git says "Already on", and still writes the reflog entry, tells the hooks and clears what a finished
            // switch clears
            stay_on_branch(git, &repo, &head, name, cancel)?;
            return Ok(Vec::new());
        }
        let uses = branch_uses(&repo, name, false);
        if !uses.is_empty() {
            return Err(branch_in_use_error(&uses, name, BranchVerb::Switch));
        }
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable(OP, &BRANCH_HOOKS)?;
    let new_commit = repo.find_commit(target_id).map_err(|e| super::fatal(&e))?;
    let new_tree = new_commit.tree().map_err(|e| super::fatal(&e))?;
    let old_commit = head.commit().and_then(|id| repo.find_commit(id).ok());
    let old_tree = old_commit.as_ref().and_then(|c| c.tree().ok());
    let changes: Vec<Change> = checkout_guards::changes(&repo, old_tree.as_ref(), &new_tree)?;
    drop((new_tree, old_tree, new_commit, old_commit));
    let request = MoveRequest { git, location, operation: OP, wording: Wording::SWITCH, changes: &changes };
    // the proof, a first time before anything is announced or locked: a refusal here costs nothing, and its token is
    // used again when the index under the lock is what it saw
    let first = worktree_guard::prove_move(&request, &repo, &repo.index().map_err(|e| super::fatal(&e))?)?;
    cancel.check()?;

    // The owner file comes before any lock: a switch of ours that was killed leaves HEAD.lock and index.lock, which are
    // removed here only when they are provably that switch's own (see `lock_owner`); a live owner is never disturbed.
    let mut owner = SwitchOwner::claim(repo.path(), OP)?;

    // HEAD is locked first and checked: from here on nobody can move it, and a failure to move it later is not a surprise.
    let lock = HeadLock::take(&repo, OP)?;
    owner.locked_head(&repo.path().join("HEAD.lock"))?;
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

    // the move happens under the index lock, which is taken now, with the index read after it
    let txn = match IndexTxn::begin(&super::resolved_folder(repo.path()), OP) {
        Ok(txn) => txn,
        Err(error) => return Err(stop(&mut hooks, error)),
    };
    if let Err(error) = owner.locked_index(&repo.path().join("index.lock")) {
        return Err(stop(&mut hooks, error));
    }
    // directly before the move, under the lock, the proof that counts: the first one when the index is what it saw
    let mut txn = txn;
    let token = if first.still_valid(&txn.index) {
        first
    } else {
        match worktree_guard::prove_move(&request, &txn.repo, &txn.index) {
            Ok(token) => token,
            Err(error) => return Err(stop(&mut hooks, error)),
        }
    };
    // The branch of a remote-only name is made before any file changes, so that a refusal or a failure of the move
    // takes it back and a second switch has nothing left to do but the files.
    let before_config = std::fs::read_to_string(location.common_directory.join("config")).ok();
    let mut made_branch = false;
    if let Target::Remote { id, tracking_ref, remote, merge } = &target {
        let made = (|| -> Result<()> {
            super::failpoint("switch:branch-ref")
                .map_err(|e| git_error(format!("fatal: cannot create a ref: {e}"), 128))?;
            identity::update_ref(
                &repo,
                &branch_ref(name),
                *id,
                None,
                &who,
                &format!("branch: Created from {tracking_ref}"),
            )
            .map_err(|e| ref_error(OP, &repo, &branch_ref(name), e))?;
            made_branch = true;
            super::failpoint("switch:upstream")
                .map_err(|e| git_error(format!("fatal: cannot write config: {e}"), 128))?;
            set_upstream(location, name, remote, merge)
        })();
        if let Err(error) = made {
            if made_branch {
                take_back_branch(&repo, location, name, *id, &before_config, OP);
            }
            return Err(stop(&mut hooks, error));
        }
    }
    let take_back = || {
        if made_branch {
            take_back_branch(&repo, location, name, target_id, &before_config, OP);
        }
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
    let files_done = |done: usize, total: usize| {
        if let Some(report) = progress {
            report(crate::progress::Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (done * 100 / total) as i32),
                completed: Some(done as i64),
                total: Some(total as i64),
                can_cancel: false,
                is_remote: false,
                detail: None,
            });
        }
    };
    // The racily clean entries are compared with their files now, while the files and the attributes are still those of the
    // branch being left: Git refreshes the index before a switch and takes an entry found clean there as up to date from
    // then on, also when the new branch's attributes no longer explain the file's line ends. (The write stats the
    // entries of the files it makes itself.)
    if let Err(error) = super::staging::smudge_racy_entries(&mut txn, git, OP) {
        take_back();
        let cause =
            format!("fatal: the index could not be compared with the files ({}); nothing was changed", error.message());
        return Err(stop(&mut hooks, git_error(cause, 128)));
    }
    let applied = match worktree_writer::apply_with_progress(
        token,
        &mut txn.index,
        progress.map(|_| &files_done as &dyn Fn(usize, usize)),
    ) {
        Ok(applied) => applied,
        Err(stopped) => {
            take_back();
            let error = if stopped.changed {
                halfway(stopped.cause)
            } else {
                git_error(format!("fatal: {}; nothing was changed", stopped.cause), 128)
            };
            return Err(stop(&mut hooks, error));
        }
    };
    // Not compared again: the comparison above ends the transaction's own (by raw bytes) also for what the write made. Where
    // the settings could not be read it did not run, and this mark keeps the write's files out of the raw one.
    txn.mark_fresh(applied.written.iter().cloned());
    let rewritten = match txn.commit_if_changed() {
        Ok(rewritten) => rewritten,
        Err(error) => {
            take_back();
            return Err(stop(&mut hooks, halfway(format!("the index could not be saved ({})", error.message()))));
        }
    };
    worktree_writer::forget_record(&git_dir);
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
    ended(&mut hooks, "committed", lines.last().expect("the HEAD line"));
    let mut kept_notices = applied.notices;
    kept_notices.extend(leave_branch_state(git, &repo));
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
    pub stale_locks: Vec<String>,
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

fn admin_folders(repo: &Repository) -> Vec<(PathBuf, String)> {
    let common = repo.commondir().to_path_buf();
    let mut out = vec![(common.clone(), String::new())];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                out.push((entry.path(), format!("worktrees/{}/", entry.file_name().to_string_lossy())));
            }
        }
    }
    out
}

/// The interrupted rename of the repository at `location`, if there is one. Call it while no write runs in this
/// repository (a rename that is running has a live owner and is skipped, but the caller's own process is not asked).
pub fn interrupted_rename(location: &RepositoryLocation) -> Option<InterruptedRename> {
    let repo = Repository::open(&location.git_directory).ok()?;
    let common = repo.commondir().to_path_buf();
    let names: Vec<String> = repo
        .references_glob("refs/heads/sgd-renaming-*")
        .ok()?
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
        let log = common.join("logs").join(&temporary);
        let Ok(text) = std::fs::read_to_string(&log) else { continue };
        let Some(message) = text.lines().last().and_then(|line| line.split_once('\t')).map(|(_, m)| m.to_string())
        else {
            continue;
        };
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
        for (admin, prefix) in admin_folders(&repo) {
            let head = std::fs::read_to_string(admin.join("HEAD")).unwrap_or_default();
            let lock = admin.join("HEAD.lock");
            if head.trim() == format!("ref: refs/heads/{old}") && lock.exists() && older(&lock) {
                stale_locks.push(format!("{prefix}HEAD.lock"));
            }
        }
        if common.join("config.lock").exists() && older(&common.join("config.lock")) {
            stale_locks.push("config.lock".to_string());
        }
        return Some(InterruptedRename {
            old: old.to_string(),
            new: new.to_string(),
            tip: tip.to_string(),
            temporary,
            old_is_gone: !exists(&repo, old),
            new_exists: exists(&repo, new),
            stale_locks,
        });
    }
    None
}

/// Finishes an interrupted rename: the new name (with the old name's reflog), the branch's settings, every HEAD that
/// named the old branch, then the temporary name goes and the stale locks with it. When the old name is still there the
/// rename had not begun: only the leftovers are removed. Nothing is removed that is not provably the dead rename's.
pub fn finish_interrupted_rename(
    git: &Git,
    location: &RepositoryLocation,
    found: &InterruptedRename,
    cancel: &Cancel,
) -> Result<()> {
    const OP: &str = "finish a branch rename";
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    let current = interrupted_rename(location)
        .filter(|c| c.temporary == found.temporary)
        .ok_or_else(|| git_error("fatal: the rename is no longer interrupted; nothing was changed", 128))?;
    let common = repo.commondir().to_path_buf();
    let tip = super::format_of(&repo)?.parse(&current.tip).map_err(|e| super::fatal(&e))?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let (old, new) = (current.old.as_str(), current.new.as_str());
    let message = format!("Branch: renamed {} to {}", branch_ref(old), branch_ref(new));
    // the locks of the dead rename (proved older than its temporary name)
    for lock in &current.stale_locks {
        let _ = std::fs::remove_file(common.join(lock));
    }
    // the reflog the dead rename kept, if it got as far as writing it
    let kept: Option<PathBuf> = std::fs::read_dir(common.join("logs")).ok().and_then(|entries| {
        let prefix = format!("sgd-reflog-{}-", current.temporary.rsplit('-').nth(1).unwrap_or(""));
        entries
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix)))
    });
    if current.old_is_gone {
        if !current.new_exists {
            make_ref(&repo, &mut hooks, &branch_ref(new), tip, &who, &message, cancel)?;
        }
        if let Some(kept) = &kept {
            let target = common.join("logs").join(branch_ref(new));
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            super::index_txn::rename_with_retry(kept, &target, std::time::Duration::from_millis(300))
                .map_err(|e| super::fatal(&e))?;
        }
        config_text::edit_config(&common, OP, |text| config_text::rename_branch_sections(text, old, new))?;
        let log_all = repo.config().ok().and_then(|c| c.get_bool("core.logallrefupdates").ok()).unwrap_or(true);
        for (admin, _) in admin_folders(&repo) {
            let head = std::fs::read_to_string(admin.join("HEAD")).unwrap_or_default();
            if head.trim() != format!("ref: refs/heads/{old}") {
                continue;
            }
            let lock = HeadLock::take_in(&admin, OP, log_all)?;
            lock.verify_symref(&branch_ref(old))?;
            if admin.components().eq(repo.path().components()) {
                lock.append_log(&LogEntry { old: tip, new: zero_beside(tip), who: &who, message: &message });
            }
            repoint_head(lock, new, tip, &who, &message)?;
        }
    } else if let Some(kept) = &kept {
        let _ = std::fs::remove_file(kept);
    }
    drop_ref(&repo, &mut hooks, &current.temporary, tip, OP, cancel)?;
    Ok(())
}
