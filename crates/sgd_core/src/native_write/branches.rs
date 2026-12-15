//! Branch create, delete, rename and switch without a Git program: `git switch --create`, `git branch --delete`,
//! `git branch --move` and `git switch`.
//!
//! The rules shared by all four:
//! - Preflight first, writes after: the name is valid, the branch exists or does not, it is not in use by another
//!   worktree (read from every worktree's own files, so a worktree whose folder is gone still counts), nothing is
//!   filtered or sparse, hooks that are active can run. A refusal changes nothing.
//! - Every ref update names the value it replaces (`reference_matching`, create-only `reference`, a locked
//!   transaction for HEAD); a competing writer that got there first makes the call fail without overwriting it.
//! - Reflog messages are Git's. Identity for them: author/committer variables, `committer.*`, `user.*` (the same
//!   resolution as a commit; with none, libgit2's `unknown`).
//! - No `gc` or maintenance runs afterwards (owner decision 8).
//!
//! **Rename (owner decision 7)** never loses the branch: the new name is created first (create-only, with the old
//! reflog copied and Git's rename entry added), then `branch.<old>.*` moves to `branch.<new>.*`, then every worktree
//! that has the old branch checked out gets its HEAD pointed at the new name, and only then is the old name deleted.
//! A failure after the first step leaves both names, and the error says so. A rebase or bisect in progress on the old
//! name is refused (Git would leave its state pointing at a name that is gone).
//!
//! **Switch** is a safe libgit2 checkout inside the owned index lock, then HEAD is moved. A modified file the target
//! changes is Git's "would be overwritten" refusal; modified files it does not touch are carried over. Not done, and
//! declined: creating a tracking branch from `origin/<name>` (Git's DWIM), sparse checkouts, paths with a `filter`
//! attribute, a branch that exists only as a remote-tracking branch.

use super::commit::{ref_error, transaction_line};
use super::guards::{self, BranchUse, BranchVerb, branch_in_use_error, branch_uses};
use super::hooks::{HookRun, HookSet, Strength};
use super::identity::{self, Ident, ReflogIdentity};
use super::index_txn::IndexTxn;
use super::refs::HeadState;
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git, model::RepositoryLocation};
use anyhow::Result;
use git2::{BranchType, ErrorCode, Oid, Repository};
use std::path::{Path, PathBuf};
use std::time::Duration;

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

/// Runs `reference-transaction` for one update (`prepared`, then the caller does the update, then `committed` or
/// `aborted`).
struct Transaction<'a> {
    line: Vec<u8>,
    hooks: &'a mut HookSet,
}

impl<'a> Transaction<'a> {
    fn prepare(hooks: &'a mut HookSet, line: Vec<u8>, cancel: &Cancel) -> Result<Transaction<'a>> {
        if let Err(error) =
            hooks.run("reference-transaction", &["prepared".into()], Some(&line), &[], Strength::Aborts, cancel)
        {
            let _ = hooks.run(
                "reference-transaction",
                &["aborted".into()],
                Some(&line),
                &[],
                Strength::Reports,
                &Cancel::new(),
            );
            return Err(error);
        }
        Ok(Transaction { line, hooks })
    }

    fn aborted(self) {
        let _ = self.hooks.run(
            "reference-transaction",
            &["aborted".into()],
            Some(&self.line),
            &[],
            Strength::Reports,
            &Cancel::new(),
        );
    }

    fn committed(self) -> Option<HookRun> {
        self.hooks
            .run(
                "reference-transaction",
                &["committed".into()],
                Some(&self.line),
                &[],
                Strength::Reports,
                &Cancel::new(),
            )
            .ok()
            .flatten()
    }
}

/// Git shows the old value of a symbolic-ref update as zeros, whatever HEAD pointed at.
fn symbolic_line(new_branch: &str) -> Vec<u8> {
    format!("{} ref:refs/heads/{new_branch} HEAD\n", super::commit::zero()).into_bytes()
}

/// Points HEAD at `refs/heads/<branch>`, but only if it is still what `expected` says. The reflog entry carries
/// `message`.
fn move_head(repo: &Repository, expected: &HeadState, branch: &str, message: &str, who: &Ident) -> Result<()> {
    let target = branch_ref(branch);
    match expected {
        HeadState::Branch { name, .. } => repo
            .reference_symbolic_matching("HEAD", &target, true, &branch_ref(name), message)
            .map(drop)
            .map_err(|e| ref_error("switch branches", repo, "HEAD", e)),
        HeadState::Detached(id) => {
            let mut transaction = repo.transaction().map_err(|e| super::fatal(&e))?;
            transaction.lock_ref("HEAD").map_err(|e| ref_error("switch branches", repo, "HEAD", e))?;
            let now = repo.find_reference("HEAD").map_err(|e| super::fatal(&e))?;
            if now.target() != Some(*id) {
                return Err(super::refs::moved("HEAD"));
            }
            drop(now);
            let signature = identity::signature_now(who)?;
            transaction
                .set_symbolic_target("HEAD", &target, Some(&signature), message)
                .map_err(|e| super::fatal(&e))?;
            transaction.commit().map_err(|e| ref_error("switch branches", repo, "HEAD", e))
        }
    }
}

// ------------------------------------------------------------------------------------------------------ create

/// `git switch --create <name>`: a branch at HEAD, then HEAD on it. The files do not change.
pub fn create_branch(git: &Git, location: &RepositoryLocation, name: &str, cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    validate(name)?;
    let repo = super::open_for_write(git, location, "create a branch")?;
    if exists(&repo, name) {
        return Err(git_error(format!("fatal: a branch named '{name}' already exists"), 128));
    }
    let head = HeadState::read(&repo)?;
    let Some(tip) = head.commit() else {
        return Err(unsupported_error(
            "create a branch",
            "this repository has no commit yet (Git moves the unborn HEAD instead of creating a branch; not done yet)"
                .to_string(),
        ));
    };
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable("create a branch", &BRANCH_HOOKS)?;
    let _identity = ReflogIdentity::apply(&repo, &who)?;
    let target = branch_ref(name);

    let create_line = transaction_line(None, Some(tip), &target);
    let transaction = Transaction::prepare(&mut hooks, create_line, cancel)?;
    if let Err(error) = repo.reference(&target, tip, false, "branch: Created from HEAD") {
        transaction.aborted();
        return Err(ref_error("create a branch", &repo, &target, error));
    }
    transaction.committed();

    let message = format!("checkout: moving from {} to {name}", head.reflog_name());
    let line = symbolic_line(name);
    let moved = Transaction::prepare(&mut hooks, line, cancel).and_then(|transaction| {
        match move_head(&repo, &head, name, &message, &who) {
            Ok(()) => {
                transaction.committed();
                Ok(())
            }
            Err(error) => {
                transaction.aborted();
                Err(error)
            }
        }
    });
    if let Err(error) = moved {
        // The branch was created a moment ago by this call and nothing points at it yet: take it back.
        if let Ok(mut created) = repo.find_reference(&target)
            && created.target() == Some(tip)
        {
            let _ = created.delete();
        }
        return Err(error);
    }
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

// ------------------------------------------------------------------------------------------------------ delete

fn upstream_of(repo: &Repository, name: &str) -> Option<Oid> {
    let branch = repo.find_branch(name, BranchType::Local).ok()?;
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
    cancel.check()?;
    let repo = super::open_for_write(git, location, "delete a branch")?;
    let mut reference = repo
        .find_reference(&branch_ref(name))
        .map_err(|_| git_error(format!("error: branch '{name}' not found"), 1))?;
    let Some(tip) = reference.target() else {
        return Err(git_error(format!("error: branch '{name}' not found"), 1));
    };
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
    hooks.ensure_runnable("delete a branch", &["reference-transaction"])?;
    let target = branch_ref(name);
    // Git shows a deletion with zeros for both values, and runs an `aborted` pass of that transaction before the real
    // one (the oracle test compares the sequence).
    let line = transaction_line(None, None, &target);
    let _ =
        hooks.run("reference-transaction", &["aborted".into()], Some(&line), &[], Strength::Reports, &Cancel::new());
    let transaction = Transaction::prepare(&mut hooks, line, cancel)?;
    // deleting what is still at `tip`, under the ref's own lock
    let deleted = reference.delete();
    if let Err(error) = deleted {
        transaction.aborted();
        return Err(ref_error("delete a branch", &repo, &target, error));
    }
    transaction.committed();
    remove_log(&repo, &target);
    remove_branch_section(location, name)?;
    Ok(BranchDeleted { name: name.to_string(), tip: tip.to_string() })
}

fn remove_log(repo: &Repository, full_name: &str) {
    let log = repo.commondir().join("logs").join(full_name);
    if repo.find_reference(full_name).is_err() {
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
}

/// The entries `branch.<name>.<variable>` of the repository's own configuration file, in order.
fn branch_entries(config: &git2::Config, name: &str) -> Vec<(String, String)> {
    let prefix = format!("branch.{name}.");
    let mut found = Vec::new();
    if let Ok(mut entries) = config.entries(None) {
        while let Some(Ok(entry)) = entries.next() {
            // git2 panics on asking for the value of a setting without one (`[branch "x"] rebase`)
            let bytes = if entry.has_value() { entry.value_bytes() } else { b"" };
            let (Ok(key), Ok(value)) = (entry.name(), std::str::from_utf8(bytes)) else { continue };
            // the section name is case-sensitive between its dots, the variable is not
            if key.len() > prefix.len() && key.starts_with(&prefix) && !key[prefix.len()..].contains('.') {
                found.push((key.to_string(), value.to_string()));
            }
        }
    }
    found
}

fn remove_branch_section(location: &RepositoryLocation, name: &str) -> Result<()> {
    let path = location.common_directory.join("config");
    let Ok(mut config) = git2::Config::open(&path) else { return Ok(()) };
    for (key, _) in branch_entries(&config, name) {
        // a multi-valued key goes at once
        let _ = config.remove_multivar(&key, ".*");
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ rename

fn now_line(old: Oid, new: Oid, who: &Ident, message: &str) -> String {
    let now = git2::Time::new(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0),
        git2::Signature::now("x", "x@x").map(|s| s.when().offset_minutes()).unwrap_or(0),
    );
    let offset = now.offset_minutes();
    let zone = format!("{}{:02}{:02}", if offset < 0 { '-' } else { '+' }, offset.abs() / 60, offset.abs() % 60);
    format!("{old} {new} {} <{}> {} {zone}\t{message}\n", who.name, who.email, now.seconds())
}

fn admin_folder(repo: &Repository, place: &str) -> PathBuf {
    if place == "main worktree" {
        repo.commondir().to_path_buf()
    } else {
        repo.commondir().join("worktrees").join(place)
    }
}

/// Re-points one worktree's HEAD from the old branch to the new one, under `HEAD.lock`, and logs it.
fn repoint_head(
    repo: &Repository,
    place: &str,
    old: &str,
    new: &str,
    tip: Oid,
    who: &Ident,
    message: &str,
) -> Result<()> {
    let admin = admin_folder(repo, place);
    let head = admin.join("HEAD");
    let lock = admin.join("HEAD.lock");
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
        Ok(file) => drop(file),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(super::lock_error("rename the branch", "HEAD.lock"));
        }
        Err(e) => return Err(git_error(format!("fatal: {e}"), 128)),
    }
    let finish = || -> Result<()> {
        let current = std::fs::read_to_string(&head).unwrap_or_default();
        if current.trim() != format!("ref: {}", branch_ref(old)) {
            return Err(super::refs::moved("HEAD"));
        }
        std::fs::write(&lock, format!("ref: {}\n", branch_ref(new)))
            .map_err(|e| git_error(format!("fatal: {e}"), 128))?;
        super::index_txn::rename_with_retry(&lock, &head, Duration::from_millis(300)).map_err(|e| super::fatal(&e))
    };
    let result = finish();
    if result.is_err() {
        let _ = std::fs::remove_file(&lock);
        return result;
    }
    let log = admin.join("logs").join("HEAD");
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(&log) {
        // Git re-points each HEAD with a symbolic-ref update whose old value is unknown: zeros in every worktree's log
        let old_value = Oid::ZERO_SHA1;
        // The worktree Git runs in also logs the removal of the old name on its HEAD, before the new one.
        if admin.components().eq(repo.path().components()) {
            let removal = now_line(tip, Oid::ZERO_SHA1, who, message);
            let _ = std::io::Write::write_all(&mut file, removal.as_bytes());
        }
        let _ = std::io::Write::write_all(&mut file, now_line(old_value, tip, who, message).as_bytes());
    }
    Ok(())
}

/// `git branch --move <old> <new>`. See the module documentation for the order and the failure rules.
pub fn rename_branch(git: &Git, location: &RepositoryLocation, old: &str, new: &str, cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    validate(new)?;
    let repo = super::open_for_write(git, location, "rename a branch")?;
    let mut old_ref =
        repo.find_reference(&branch_ref(old)).map_err(|_| git_error(format!("fatal: no branch named '{old}'"), 128))?;
    let Some(tip) = old_ref.target() else {
        return Err(git_error(format!("fatal: no branch named '{old}'"), 128));
    };
    if old == new {
        return Ok(());
    }
    if exists(&repo, new) {
        return Err(git_error(format!("fatal: a branch named '{new}' already exists"), 128));
    }
    let uses = branch_uses(&repo, old, true);
    if let Some(other) = uses.iter().find(|u| u.reason != "checked out") {
        return Err(unsupported_error(
            "rename a branch",
            format!("{} has a {} on it; finish or abort that first", other.place, other.reason),
        ));
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable("rename a branch", &["reference-transaction"])?;
    let message = format!("Branch: renamed {} to {}", branch_ref(old), branch_ref(new));
    let _identity = ReflogIdentity::apply(&repo, &who)?;
    let new_ref = branch_ref(new);
    let old_log = repo.commondir().join("logs").join(branch_ref(old));
    let old_log_text = std::fs::read_to_string(&old_log).unwrap_or_default();

    // 1. the new name, create-only; its reflog is the old one plus Git's rename entry
    let transaction = Transaction::prepare(&mut hooks, transaction_line(None, Some(tip), &new_ref), cancel)?;
    if let Err(error) = repo.reference(&new_ref, tip, false, &message) {
        transaction.aborted();
        return Err(ref_error("rename a branch", &repo, &new_ref, error));
    }
    transaction.committed();
    let new_log = repo.commondir().join("logs").join(&new_ref);
    let rename_entry = now_line(tip, tip, &who, &message);
    let _ = std::fs::write(&new_log, format!("{old_log_text}{rename_entry}"));
    let both = |what: &str| {
        git_error(
            format!("error: the branch was copied to '{new}' but {what}; '{old}' is still there. Nothing was lost."),
            128,
        )
    };

    // 2. the branch's configuration
    let local = location.common_directory.join("config");
    if let Ok(mut config) = git2::Config::open(&local) {
        let entries = branch_entries(&config, old);
        let mut seen: Vec<String> = Vec::new();
        for (key, value) in &entries {
            let renamed = format!("branch.{new}.{}", &key[format!("branch.{old}.").len()..]);
            let result = if seen.contains(&renamed) {
                config.set_multivar(&renamed, "^$", value)
            } else {
                seen.push(renamed.clone());
                config.set_str(&renamed, value)
            };
            if result.is_err() {
                return Err(both("its settings could not be copied"));
            }
        }
        for (key, _) in &entries {
            let _ = config.remove_multivar(key, ".*");
        }
    }

    // 3. every worktree that has the old name checked out
    for used in uses.iter().filter(|u| u.reason == "checked out") {
        if repoint_head(&repo, &used.place, old, new, tip, &who, &message).is_err() {
            return Err(both(&format!("the working folder of {} could not be moved to it", used.place)));
        }
    }

    // 4. the old name, only if it is still where it was
    let transaction = Transaction::prepare(&mut hooks, transaction_line(Some(tip), None, &branch_ref(old)), cancel)?;
    if let Err(error) = old_ref.delete() {
        transaction.aborted();
        let _ = ref_error("rename a branch", &repo, &branch_ref(old), error);
        return Err(both("the old name could not be removed"));
    }
    transaction.committed();
    remove_log(&repo, &branch_ref(old));
    Ok(())
}

// ------------------------------------------------------------------------------------------------------ switch

/// `git switch -- <name>`.
pub fn switch_branch(git: &Git, location: &RepositoryLocation, name: &str, cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    let repo = super::open_for_write(git, location, "switch branches")?;
    guards::refuse_sparse_checkout(&repo, "switch branches")?;
    let target_ref = branch_ref(name);
    let target = match repo.find_reference(&target_ref) {
        Ok(reference) => reference,
        Err(_) => {
            let tracking =
                repo.references_glob(&format!("refs/remotes/*/{name}")).map(|refs| refs.flatten().count()).unwrap_or(0);
            return Err(if tracking > 0 {
                unsupported_error(
                    "switch branches",
                    format!(
                        "'{name}' exists only as a remote-tracking branch, and creating a local branch from it is not done yet"
                    ),
                )
            } else {
                git_error(format!("fatal: invalid reference: {name}"), 128)
            });
        }
    };
    let Some(target_id) = target.target() else {
        return Err(git_error(format!("fatal: invalid reference: {name}"), 128));
    };
    drop(target);
    let head = HeadState::read(&repo)?;
    if matches!(&head, HeadState::Branch { name: current, .. } if current == name) {
        return Ok(());
    }
    let uses: Vec<BranchUse> = branch_uses(&repo, name, false);
    if !uses.is_empty() {
        return Err(branch_in_use_error(&uses, name, BranchVerb::Switch));
    }
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable("switch branches", &BRANCH_HOOKS)?;
    let new_commit = repo.find_commit(target_id).map_err(|e| super::fatal(&e))?;
    let new_tree = new_commit.tree().map_err(|e| super::fatal(&e))?;
    let old_commit = head.commit().and_then(|id| repo.find_commit(id).ok());
    let old_tree = old_commit.as_ref().and_then(|c| c.tree().ok());
    let changed = guards::switch_paths(&repo, old_tree.as_ref(), &new_tree)?;
    guards::refuse_filtered(&repo, "switch branches", &changed)?;
    drop((new_tree, old_tree, new_commit, old_commit));
    let old_id = head.commit();
    let workdir = location.worktree_path.clone().expect("checked by open_for_write");
    drop(repo);
    cancel.check()?;

    // the checkout happens under the index lock
    let mut txn = IndexTxn::begin_retry(&workdir, "switch branches", Duration::from_millis(0))?;
    let object = txn.repo.find_commit(target_id).map_err(|e| super::fatal(&e))?;
    let mut options = git2::build::CheckoutBuilder::new();
    options.safe();
    if let Err(error) = txn.repo.checkout_tree(object.as_object(), Some(&mut options)) {
        return Err(checkout_error(&error));
    }
    drop(object);
    let _ = &mut txn;
    let rewritten = txn.commit_if_changed().map_err(|e| super::fatal(&e))?;

    let repo = Repository::open(&workdir).map_err(|e| super::fatal(&e))?;
    let _identity = ReflogIdentity::apply(&repo, &who)?;
    let message = format!("checkout: moving from {} to {name}", head.reflog_name());
    let mut reported: Vec<HookRun> = Vec::new();
    if rewritten
        && let Ok(Some(run)) =
            hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new())
    {
        reported.push(run);
    }
    let transaction = Transaction::prepare(&mut hooks, symbolic_line(name), &Cancel::new())?;
    match move_head(&repo, &head, name, &message, &who) {
        Ok(()) => {
            transaction.committed();
        }
        Err(error) => {
            transaction.aborted();
            return Err(error);
        }
    }
    let zero = Oid::ZERO_SHA1;
    let _ = hooks.run(
        "post-checkout",
        &[old_id.unwrap_or(zero).to_string(), target_id.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    Ok(())
}

/// Git's refusal for a checkout that would lose local changes, from libgit2's conflict error.
fn checkout_error(error: &git2::Error) -> anyhow::Error {
    if error.code() == ErrorCode::Conflict {
        git_error(
            format!(
                "error: Your local changes to the following files would be overwritten by checkout:\n{}\n\
                 Please commit your changes or stash them before you switch branches.\nAborting",
                error.message()
            ),
            1,
        )
    } else {
        super::fatal(error)
    }
}
