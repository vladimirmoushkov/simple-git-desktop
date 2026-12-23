//! Rewriting local history without a Git program: undo the last commit and squash consecutive commits. The result is
//! what the Git command line version of the app leaves (`revisions.rs`), and the tests compare the two.
//!
//! **Undo** moves the branch to the commit's first parent (a root commit leaves the branch unborn: its ref and reflog
//! go) and writes `ORIG_HEAD`. The index is left alone when it already differs from the undone commit (staged work is
//! never replaced), and is otherwise set to the parent's tree, which is `git reset --mixed`: the commit's changes stay in
//! the working folder as unstaged changes (new files untracked). The working folder is never touched.
//!
//! **Squash** writes one commit with the newest selected commit's tree on the parent of the oldest one, then replays
//! the commits after the selection on it with their trees, messages, authors and dates, and moves the branch. No file
//! of the working folder or the index changes.
//!
//! Before anything is written: HEAD is on `branch` at `expected_head` and no merge, rebase, cherry-pick or revert is
//! in progress (otherwise "the selected branch or HEAD changed"), `HEAD.lock` and (undo) `index.lock` are held, and
//! hooks that are active can run. Every ref update names the value it replaces. What cannot be done exactly like Git
//! (signed commits, a commit encoding other than UTF-8) is refused by name before the first write.

use super::branches::{ended, prepared};
use super::commit::{ref_error, transaction_line};
use super::guards;
use super::head::{HeadLock, LogEntry};
use super::hooks::{HookSet, RefTransaction, Strength};
use super::identity::{self, Ident, Role};
use super::index_txn::IndexTxn;
use super::refs::{self, HeadState};
use crate::model::{Identity, RepositoryLocation, UndoCommitResult};
use crate::object_id::{Format, zero_beside};
use crate::parse::{ensure_object_id, operation};
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};

const HOOKS: [&str; 2] = ["reference-transaction", "post-index-change"];

fn changed() -> anyhow::Error {
    git_error("The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.", 1)
}

/// HEAD is on `refs/heads/<branch>` at `expected` and no operation is in progress.
pub(super) fn verify_checkout(repo: &Repository, branch: &str, expected: Oid) -> Result<()> {
    let head = HeadState::read(repo)?;
    match head {
        HeadState::Branch { name, target: Some(tip) } if name == branch && tip == expected => {}
        _ => return Err(changed()),
    }
    if operation(repo.path())?.is_some() {
        return Err(changed());
    }
    Ok(())
}

fn committer(git: &Git, repo: &Repository) -> Result<Ident> {
    let config = repo.config()?;
    identity::reflog_committer(git, &config, None)
}

fn step(name: &str, what: &str) -> Result<()> {
    super::failpoint(name).map_err(|e| git_error(format!("fatal: {what}: {e}"), 128))
}

/// Moves `refs/heads/<branch>` from `old` to `new` the way `git update-ref -m <message>` does with HEAD on that branch:
/// one `reference-transaction` announcement naming the branch, the update under the ref's lock with the old
/// value checked, and Git's reflog lines. `new == None` deletes the branch (its reflog goes; HEAD's log gets the
/// deletion line).
#[allow(clippy::too_many_arguments)]
fn move_branch(
    repo: &Repository,
    hooks: &mut HookSet,
    head_lock: &HeadLock,
    branch: &str,
    old: Oid,
    new: Option<Oid>,
    who: &Ident,
    message: &str,
    failpoint: &str,
    cancel: &Cancel,
) -> Result<()> {
    let full = format!("refs/heads/{branch}");
    // `update-ref refs/heads/<branch>`: Git 2.56 announces the branch alone (see `RefTransaction`)
    let transaction = match new {
        Some(new) => RefTransaction::new(transaction_line(Format::of_id(new), Some(old), Some(new), &full)),
        None => RefTransaction::deletion(old, &full),
    };
    if new.is_none() {
        transaction.prepare_deletion(hooks, cancel)?;
    } else {
        transaction.prepare(hooks, cancel)?;
    }
    let result = match new {
        Some(new) => {
            step(failpoint, "cannot update the branch")?;
            identity::update_ref(repo, &full, new, Some(old), who, message)
                .map_err(|e| ref_error("rewrite", repo, &full, e))
        }
        None => step(failpoint, "cannot delete the branch").and_then(|()| {
            refs::delete_ref(repo, &full, old, "undo the last commit")?;
            head_lock.append_log(&LogEntry { old, new: zero_beside(old), who, message: "" });
            let log = repo.commondir().join("logs").join(&full);
            let _ = std::fs::remove_file(log);
            Ok(())
        }),
    };
    match result {
        Ok(()) => {
            transaction.committed(hooks);
            Ok(())
        }
        Err(error) => {
            transaction.aborted(hooks);
            Err(error)
        }
    }
}

/// `ORIG_HEAD` set to `commit`, announced like Git's update of a pseudo reference.
fn save_orig_head(
    repo: &Repository,
    hooks: &mut HookSet,
    commit: Oid,
    who: &Ident,
    message: &str,
    cancel: &Cancel,
) -> Result<()> {
    let current = repo.refname_to_id("ORIG_HEAD").ok();
    // zeros for the old id, whatever it was: Git's `update-ref` without an expected value announces it so
    let line = transaction_line(Format::of_id(commit), None, Some(commit), "ORIG_HEAD");
    prepared(hooks, &line, cancel)?;
    let result = step("undo:orig-head", "cannot write ORIG_HEAD").and_then(|()| {
        identity::update_ref(repo, "ORIG_HEAD", commit, current, who, message)
            .map_err(|e| ref_error("undo the last commit", repo, "ORIG_HEAD", e))
    });
    match result {
        Ok(()) => {
            ended(hooks, "committed", &line);
            Ok(())
        }
        Err(error) => {
            ended(hooks, "aborted", &line);
            Err(error)
        }
    }
}

/// Undoes the last commit: see the module's description. `UndoCommitResult::staged` is true when the index already
/// held changes and was left alone.
pub fn undo_commit(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    cancel: &Cancel,
) -> Result<UndoCommitResult> {
    const OP: &str = "undo the last commit";
    ensure_object_id(expected_head)?;
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    guards::refuse_sparse_checkout(&repo, OP)?;
    let expected = super::format_of(&repo)?.parse(expected_head).map_err(|e| super::fatal(&e))?;
    verify_checkout(&repo, branch, expected)?;
    let commit = repo.find_commit(expected).map_err(|_| changed())?;
    let parent = commit.parent(0).ok();
    let message = crate::native_picks::read_messages(git, location, &[expected_head.to_string()])
        .map_err(|decline| unsupported_error("read the commit messages", decline.to_string()))?
        .remove(0)
        .ok_or_else(|| git_error("Git could not read one of the selected commit messages.", 1))?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;

    let head_lock = HeadLock::take(&repo, OP)?;
    head_lock.verify(&HeadState::Branch { name: branch.to_string(), target: Some(expected) })?;
    let mut txn = IndexTxn::begin(&super::resolved_folder(repo.path()), OP)?;
    // Again under the locks: nobody moved the branch or started an operation since the first look
    verify_checkout(&repo, branch, expected)?;

    // an index that already differs from the commit keeps its changes; unmerged entries count as a difference
    let keep_staged = if txn.index.has_conflicts() {
        true
    } else {
        let staged_tree = super::commit::tree_without_intent_to_add(&txn.repo, &mut txn.index)?;
        staged_tree != commit.tree_id()
    };
    let replaced = !keep_staged;
    if replaced {
        match &parent {
            Some(parent) => {
                let tree = parent.tree().map_err(|e| super::fatal(&e))?;
                txn.index.read_tree(&tree).map_err(|e| super::fatal(&e))?;
            }
            None => txn.index.clear().map_err(|e| super::fatal(&e))?,
        }
    }
    cancel.check()?;

    save_orig_head(&repo, &mut hooks, expected, &who, "save commit before undo", cancel)?;
    move_branch(
        &repo,
        &mut hooks,
        &head_lock,
        branch,
        expected,
        parent.as_ref().map(git2::Commit::id),
        &who,
        "undo last commit",
        "undo:branch",
        cancel,
    )?;
    drop(head_lock);

    if replaced {
        let installed = step("undo:index", "cannot write the index").and_then(|()| {
            // a racy file is compared as `git add` reads it (a converted one keeps its size), then the index is saved
            super::staging::smudge_racy_entries(&mut txn, git, OP).map_err(|e| super::fatal(&e))?;
            txn.commit().map_err(|e| super::fatal(&e))
        });
        if let Err(error) = installed {
            // the branch goes back to where it was
            let restored = match &parent {
                Some(parent) => identity::update_ref(
                    &repo,
                    &format!("refs/heads/{branch}"),
                    expected,
                    Some(parent.id()),
                    &who,
                    "restore commit after undo index update failed",
                )
                .map_err(|e| ref_error(OP, &repo, branch, e)),
                None => identity::update_ref(
                    &repo,
                    &format!("refs/heads/{branch}"),
                    expected,
                    None,
                    &who,
                    "restore commit after undo index update failed",
                )
                .map_err(|e| ref_error(OP, &repo, branch, e)),
            };
            return Err(match restored {
                Ok(()) => error.context("Git could not install the new index. The original branch tip was restored."),
                Err(rollback) => error.context(format!(
                    "Git could not install the new index or restore the original branch tip. Refresh before continuing. ({rollback})"
                )),
            });
        }
        let _ = hooks.run(
            "post-index-change",
            &["1".to_string(), "0".to_string()],
            None,
            &[],
            Strength::Reports,
            &Cancel::new(),
        );
    }
    Ok(UndoCommitResult { message, staged: keep_staged })
}

/// What a squash needs from one commit that is replayed after the selection.
struct Replay {
    tree: Oid,
    message: String,
    author: git2::Signature<'static>,
    committer: git2::Signature<'static>,
}

fn consecutive() -> anyhow::Error {
    git_error("Select consecutive commits without merge commits.", 1)
}

pub(super) fn plain_message(commit: &git2::Commit<'_>, what: &str) -> Result<String> {
    if let Some(encoding) = commit.message_encoding().ok().flatten()
        && !encoding.eq_ignore_ascii_case("utf-8")
        && !encoding.eq_ignore_ascii_case("utf8")
    {
        return Err(unsupported_error(
            "squash commits",
            format!("{what} {} has a message in {encoding}, which cannot be rewritten here", commit.id()),
        ));
    }
    match std::str::from_utf8(commit.message_bytes()) {
        Ok(text) => Ok(text.to_string()),
        Err(_) => Err(unsupported_error(
            "squash commits",
            format!("{what} {} has a message that is not UTF-8, which cannot be rewritten here", commit.id()),
        )),
    }
}

/// Replaces consecutive commits of the checked-out branch with one commit that has their combined tree, and replays
/// the commits after them. Returns the branch's new tip.
#[allow(clippy::too_many_arguments)]
pub fn squash_commits(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    commits: &[String],
    message: &str,
    identity: Option<&Identity>,
    cancel: &Cancel,
) -> Result<String> {
    const OP: &str = "squash commits";
    if commits.len() < 2 {
        anyhow::bail!("Select at least two commits.");
    }
    if message.trim().is_empty() {
        anyhow::bail!("A commit message is required.");
    }
    for id in commits {
        ensure_object_id(id)?;
    }
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    let expected = super::format_of(&repo)?.parse(expected_head).map_err(|e| super::fatal(&e))?;
    verify_checkout(&repo, branch, expected)?;
    {
        let config = repo.config()?;
        guards::refuse_valueless(&config, OP, &["user.name", "user.email", "i18n.commitencoding"])?;
        if let Some((_, reason)) = guards::unsupported_commit_setting(&config)
            && (reason.contains("gpgSign") || reason.contains("commitEncoding"))
        {
            return Err(unsupported_error(OP.to_string(), reason));
        }
    }

    // the selection: every id names a commit, none is repeated, none is a merge, and they form one line
    let mut selected: Vec<git2::Commit> = Vec::new();
    for id in commits {
        let oid = super::format_of(&repo)?.parse(id).map_err(|e| super::fatal(&e))?;
        let commit = repo.find_commit(oid).map_err(|_| consecutive())?;
        if selected.iter().any(|known| known.id() == commit.id()) {
            anyhow::bail!("An item with the same key has already been added.");
        }
        if commit.parent_count() > 1 {
            return Err(consecutive());
        }
        selected.push(commit);
    }
    let parents: Vec<Oid> = selected.iter().filter_map(|c| c.parent_id(0).ok()).collect();
    let tips: Vec<&git2::Commit> = selected.iter().filter(|c| !parents.contains(&c.id())).collect();
    if tips.len() != 1 {
        return Err(consecutive());
    }
    let newest = tips[0].clone();
    let mut walked = 0;
    let mut oldest_parent: Option<Oid> = Some(newest.id());
    while let Some(current) = oldest_parent
        && let Some(commit) = selected.iter().find(|c| c.id() == current)
    {
        oldest_parent = commit.parent_id(0).ok();
        walked += 1;
    }
    if walked != commits.len() {
        return Err(consecutive());
    }

    // the commits after the selection, newest first, on one first-parent line
    let mut replay: Vec<Replay> = Vec::new();
    if newest.id() != expected {
        if newest.id() != expected && !repo.graph_descendant_of(expected, newest.id()).unwrap_or(false) {
            return Err(git_error("Select commits from the current branch.", 1));
        }
        let mut next = expected;
        while next != newest.id() {
            let commit = repo.find_commit(next).map_err(|e| super::fatal(&e))?;
            if commit.parent_count() != 1 {
                return Err(git_error(
                    "Squash across a merge is available only on a linear part of the current branch.",
                    1,
                ));
            }
            replay.push(Replay {
                tree: commit.tree_id(),
                message: plain_message(&commit, "the commit")?,
                author: commit.author().to_owned(),
                committer: commit.committer().to_owned(),
            });
            next = commit.parent_id(0).map_err(|e| super::fatal(&e))?;
        }
    }
    let config = repo.config()?;
    let author_ident = identity::resolve(git, &config, identity, Role::Author)?;
    let committer_ident = identity::resolve(git, &config, identity, Role::Committer)?;
    let author = identity::signature(git, Role::Author, &author_ident)?;
    let committer = identity::signature(git, Role::Committer, &committer_ident)?;
    let who = identity::reflog_committer(git, &config, None)?;
    drop(config);
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;

    let head_lock = HeadLock::take(&repo, OP)?;
    head_lock.verify(&HeadState::Branch { name: branch.to_string(), target: Some(expected) })?;
    verify_checkout(&repo, branch, expected)?;

    // the objects: they are only reachable after the branch moves, so a failure here leaves nothing but unreferenced
    // objects
    let parent_commit = match oldest_parent {
        Some(id) => Some(repo.find_commit(id).map_err(|e| super::fatal(&e))?),
        None => None,
    };
    let newest_tree = repo.find_tree(newest.tree_id()).map_err(|e| super::fatal(&e))?;
    let parent_refs: Vec<&git2::Commit> = parent_commit.iter().collect();
    let mut created =
        repo.commit(None, &author, &committer, message, &newest_tree, &parent_refs).map_err(|e| super::fatal(&e))?;
    for entry in replay.iter().rev() {
        let tree = repo.find_tree(entry.tree).map_err(|e| super::fatal(&e))?;
        let previous = repo.find_commit(created).map_err(|e| super::fatal(&e))?;
        created = repo
            .commit(None, &entry.author, &entry.committer, &entry.message, &tree, &[&previous])
            .map_err(|e| super::fatal(&e))?;
    }
    cancel.check()?;
    move_branch(
        &repo,
        &mut hooks,
        &head_lock,
        branch,
        expected,
        Some(created),
        &who,
        "squash selected commits",
        "squash:ref",
        cancel,
    )?;
    Ok(created.to_string())
}
