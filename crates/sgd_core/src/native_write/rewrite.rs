//! Rewriting local history: undo the last commit and squash consecutive commits. The result is what the plain Git commands
//! leave (`tests/common/git_does.rs` has them); `tests/native_local_writes/t5d_rewrite.rs` compares the two.
//!
//! **Undo** moves the branch to the commit's first parent (a root commit leaves the branch unborn: its ref and reflog
//! go) and writes `ORIG_HEAD`. The index is left alone when it already differs from the undone commit (staged work is
//! never replaced), and is otherwise set to the parent's tree, which is `git reset --mixed`: the commit's changes stay in
//! the working folder as unstaged changes (new files untracked). The working folder is never touched.
//!
//! In a **sparse checkout** the entries keep their skip-worktree bits, and a file that comes back has none. What the
//! commit did to files outside is then not staged and cannot be (nor is it in the working folder, unless the file is
//! there all the same), so the next commit would lack it: the undo names those files first ([`UndoLeavesOut`]) and goes on when the person has agreed.
//!
//! **Squash** writes one commit with the newest selected commit's tree on the parent of the oldest one, then replays
//! the commits after the selection on it with their trees, messages, authors and dates, and moves the branch. No file
//! of the working folder or the index changes.
//!
//! Before anything is written: HEAD is on `branch` at `expected_head` and no merge, rebase, cherry-pick or revert is
//! in progress (otherwise "the selected branch or HEAD changed"), `HEAD.lock` and (undo) `index.lock` are held, and
//! hooks that are active can run. Every ref update names the value it replaces. What cannot be done exactly like Git
//! (a commit encoding other than UTF-8) is refused by name before the first write.

use super::branches::{ended, prepared};
use super::checkout_guards::{self, Change, Leaf};
use super::commit::{ref_error, transaction_line};
use super::cut_off;
use super::guards;
use super::head::{HeadLock, LogEntry};
use super::hooks::{HookSet, RefTransaction, Strength};
use super::identity::{self, Ident, Role};
use super::index_txn::IndexTxn;
use super::refs::{self, HeadState};
use super::signing::{self, NewCommit, NotSigned, Signer, Waiting};
use super::sparse::Rules;
use super::sparse_move::{self, SKIP_WORKTREE};
use crate::ancestry::leads_to;
use crate::errors::{git_error, unsupported_error};
use crate::model::{Identity, RepositoryLocation, UndoCommitResult};
use crate::object_id::{Format, zero_beside};
use crate::parse::{ensure_object_id, operation};
use crate::progress::Progress;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Index, IndexEntry, Oid, Repository};

const HOOKS: [&str; 2] = ["reference-transaction", "post-index-change"];

fn changed() -> anyhow::Error {
    git_error("The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.", 1)
}

/// HEAD is on `refs/heads/<branch>` at `expected` and no operation is in progress.
pub(super) fn verify_checkout(repo: &Repository, branch: &str, expected: Oid) -> Result<()> {
    let head = HeadState::read_to_write(repo)?;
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
    let config = crate::config_value::as_they_are(repo)?;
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
            crate::ref_store::remove_log(repo, &full);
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
        let _flushes = super::flush::orig_head();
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

/// The files of the last commit whose changes the next commit lacks after an undo in a sparse checkout: those outside the
/// patterns (also when they are on the disk: the status shows them, but staging leaves every path outside alone), and one
/// inside that has the skip-worktree bit and is not on the disk. The undo stops
/// with this error, nothing changed, until it is given back as what the person has agreed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoLeavesOut {
    /// In the order of their paths.
    pub files: Vec<String>,
}

impl std::fmt::Display for UndoLeavesOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The commit changed files that are outside this sparse checkout or left out of it. After an undo the next commit \
             will not have these changes: they cannot be staged here, and where the file is not in the working folder they \
             are not shown as changed either.\nNothing was undone yet. The files:"
        )?;
        self.files.iter().try_for_each(|file| write!(f, "\n\t{file}"))
    }
}

impl std::error::Error for UndoLeavesOut {}

/// The question of an undo inside `error`, if that is what it is.
pub fn undo_leaves_out(error: &anyhow::Error) -> Option<&UndoLeavesOut> {
    error.chain().find_map(|cause| cause.downcast_ref::<UndoLeavesOut>())
}

/// How the index of a sparse checkout goes back by one commit. Everything is asked before anything is written.
struct SparseUndo {
    /// From the commit (`old`) to its parent (`new`).
    changes: Vec<Change>,
}

impl SparseUndo {
    fn plan(
        txn: &IndexTxn,
        rules: &Rules,
        commit: &git2::Commit<'_>,
        parent: Option<&git2::Commit<'_>>,
        agreed: Option<&UndoLeavesOut>,
        operation: &str,
    ) -> Result<SparseUndo> {
        let workdir = txn.repo.workdir().ok_or_else(changed)?;
        sparse_move::refuse_names_behind_a_link(workdir, &txn.index, operation)?;
        let tree = commit.tree().map_err(|e| super::fatal(&e))?;
        let before = parent.map(git2::Commit::tree).transpose().map_err(|e| super::fatal(&e))?;
        // asked the way the commit went, because the first commit has nothing before it
        let changes: Vec<Change> = checkout_guards::changes_for(&txn.repo, before.as_ref(), &tree, operation)?
            .into_iter()
            .map(|Change { path, old, new }| Change { path, old: new, new: old })
            .collect();
        let mut files = Vec::new();
        let mut kept_by_setting = Vec::new();
        for Change { path, .. } in &changes {
            let has_bit = checkout_guards::exact_entry(&txn.index, path).is_some_and(|entry| is_left_out(&entry));
            let is_there = has_bit && std::fs::symlink_metadata(workdir.join(path)).is_ok();
            if !rules.contains(path.as_bytes()) || (has_bit && !is_there) {
                files.push(path.clone());
            }
            if is_there {
                kept_by_setting.push(format!("'{path}'"));
            }
        }
        if !files.is_empty() && agreed.is_none_or(|agreed| agreed.files != files) {
            return Err(UndoLeavesOut { files }.into());
        }
        // (without the setting an entry whose file is there has no bit)
        if !kept_by_setting.is_empty() {
            return Err(unsupported_error(
                operation,
                format!(
                    "the commit changed {}, which the index marks as left out of the sparse checkout and which is on the \
                     disk (sparse.expectFilesOutsideOfPatterns is on), and Git does not undo that either; nothing was \
                     changed",
                    kept_by_setting.join(", ")
                ),
            ));
        }
        Ok(SparseUndo { changes })
    }

    fn apply(&self, txn: &mut IndexTxn) -> Result<(), git2::Error> {
        let changes = self.changes.iter().map(|Change { path, old, new }| (path.as_bytes(), *old, *new));
        set_back(txn, changes, true)
    }
}

/// Sets the entries of `changes` (path, what the commit has there, what its parent has) to the parent's. All others stay as
/// they are, stat data, marks and the record of resolved conflicts included, as after `git reset`; only entries that were
/// merely intended go, as there. `keep_left_out`: a changed file keeps its skip-worktree bit.
fn set_back<'c>(
    txn: &mut IndexTxn,
    changes: impl Iterator<Item = (&'c [u8], Leaf, Leaf)>,
    keep_left_out: bool,
) -> Result<(), git2::Error> {
    // (no look at the objects: in a partial clone those of left-out files may be missing)
    txn.without_repository(|index| {
        let remove = |index: &mut Index, path: &[u8]| match crate::paths::from_bytes(path) {
            Some(path) => index.remove(&path, 0),
            None => Err(git2::Error::from_str("a path in the index cannot be named on this system")),
        };
        let only_intended: Vec<Vec<u8>> =
            index.iter().filter(|entry| entry.flags_extended & INTENT_TO_ADD != 0).map(|entry| entry.path).collect();
        only_intended.iter().try_for_each(|path| remove(index, path))?;
        let mut back = Vec::new();
        for (path, old, new) in changes {
            match new {
                Some(target) => {
                    let had_bit = keep_left_out
                        && std::str::from_utf8(path).is_ok_and(|path| {
                            checkout_guards::exact_entry(index, path).is_some_and(|e| is_left_out(&e))
                        });
                    let entry = sparse_move::entry_without_stat("", target, had_bit);
                    back.push(IndexEntry { path: path.to_vec(), ..entry });
                }
                None if old.is_some() => remove(index, path)?,
                None => {}
            }
        }
        // (after the removals: a file may come back where a folder was)
        back.iter().try_for_each(|entry| index.add(entry))
    })
}

const INTENT_TO_ADD: u16 = 0x2000;

fn is_left_out(entry: &IndexEntry) -> bool {
    entry.flags_extended & SKIP_WORKTREE != 0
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
    undo_commit_agreed(git, location, branch, expected_head, None, cancel)
}

/// [`undo_commit`] with what the person has agreed to leave out of the next commit (see [`UndoLeavesOut`]).
pub fn undo_commit_agreed(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    agreed: Option<&UndoLeavesOut>,
    cancel: &Cancel,
) -> Result<UndoCommitResult> {
    const OP: &str = "undo the last commit";
    ensure_object_id(expected_head)?;
    cancel.check()?;
    let repo = super::open_for_write(git, location, OP)?;
    super::interrupted_merge::before_write(&repo, OP)?;
    super::stopped_switch::before_write(git, &repo, cancel)?;
    let expected = super::format_of(&repo)?.parse(expected_head).map_err(|e| super::fatal(&e))?;
    verify_checkout(&repo, branch, expected)?;
    let commit = repo.find_commit(expected).map_err(|_| changed())?;
    cut_off::refuse_at_a_cut(&commit, OP)?;
    // (a commit whose parent is missing is not the first one)
    let parent = match commit.parent_count() {
        0 => None,
        _ => Some(commit.parent(0).map_err(|e| super::fatal(&e))?),
    };
    let message = crate::native_picks::message_of(git, &repo, location, &commit)
        .map_err(|decline| unsupported_error("read the commit messages", decline.to_string()))?;
    let who = committer(git, &repo)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;

    let head_lock = HeadLock::take(&repo, OP)?;
    head_lock.verify(&HeadState::Branch { name: branch.to_string(), target: Some(expected) })?;
    let mut txn = IndexTxn::begin_in(&repo, OP, None)?;
    // Again under the locks: nobody moved the branch or started an operation since the first look
    verify_checkout(&repo, branch, expected)?;

    // an index that already differs from the commit keeps its changes; unmerged entries count as a difference
    let keep_staged = if txn.index.has_conflicts() {
        true
    } else {
        let staged_tree = super::commit::tree_of(&mut txn)?;
        staged_tree != commit.tree_id()
    };
    let replaced = !keep_staged;
    if replaced {
        // (staged work stays, and with it everything the commit did)
        let rules = Rules::read(&txn.repo, OP)?;
        match &parent {
            _ if !rules.is_off() => {
                let plan = SparseUndo::plan(&txn, &rules, &commit, parent.as_ref(), agreed, OP)?;
                plan.apply(&mut txn).map_err(|e| super::fatal(&e))?;
            }
            Some(parent) => {
                // (a skip-worktree bit on a file the commit changed goes: with it the change would not be shown)
                let parents = parent.tree().map_err(|e| super::fatal(&e))?;
                let changes = commit
                    .tree()
                    .and_then(|tree| checkout_guards::differences(&txn.repo, Some(tree.id()), parents.id()))
                    .map_err(|e| super::fatal(&e))?;
                if changes.iter().all(|(path, ..)| crate::paths::from_bytes(path).is_some()) {
                    let changes = changes.iter().map(|(path, old, new)| (path.as_slice(), *old, *new));
                    set_back(&mut txn, changes, false).map_err(|e| super::fatal(&e))?;
                } else {
                    // (Windows, a name that is not UTF-8: no single entry can be named there, the whole tree can be read)
                    txn.index.read_tree(&parents).map_err(|e| super::fatal(&e))?;
                }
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
    id: Oid,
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

/// Says which commit of a squash the signing program did not sign. Another error stays what it is.
fn not_squashed(
    error: anyhow::Error,
    replayed: Option<Oid>,
    message: &str,
    committer: &git2::Signature<'_>,
    signer: Option<&Signer>,
) -> anyhow::Error {
    let Some(NotSigned { said, advice }) = error.downcast_ref::<NotSigned>() else { return error };
    let subject = message.lines().next().unwrap_or_default();
    let which = match replayed {
        Some(id) => format!("Commit {} ({subject}), which comes after the squashed ones,", &id.to_string()[..8]),
        None => "The squashed commit".to_string(),
    };
    let key = if signer.is_some_and(Signer::key_is_the_committers) {
        format!(
            "No user.signingKey is set, and then each commit needs the key of its own committer, here {} <{}>: set \
             user.signingKey to sign them all with your key.",
            committer.name().unwrap_or_default(),
            committer.email().unwrap_or_default()
        )
    } else {
        "user.signingKey decides which key signs.".to_string()
    };
    let advice = advice.as_ref().map(|advice| format!(" {advice}")).unwrap_or_default();
    git_error(format!("{which} could not be signed, so nothing was changed. {key}{advice}\n\n{}", said.trim_end()), 1)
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
    squash_with_progress(git, location, branch, expected_head, commits, message, identity, None, cancel)
}

/// As `squash_commits`; `progress` hears when the person's signing program is waited for.
///
/// With `commit.gpgSign` every new commit is signed, the replayed ones too, each as its own committer unless
/// `user.signingKey` names the key. No lock is held meanwhile, and the branch moves only when all are signed.
#[allow(clippy::too_many_arguments)]
pub fn squash_with_progress(
    git: &Git,
    location: &RepositoryLocation,
    branch: &str,
    expected_head: &str,
    commits: &[String],
    message: &str,
    identity: Option<&Identity>,
    progress: Option<&dyn Fn(Progress)>,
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
    super::interrupted_merge::before_write(&repo, OP)?;
    let expected = super::format_of(&repo)?.parse(expected_head).map_err(|e| super::fatal(&e))?;
    verify_checkout(&repo, branch, expected)?;
    {
        let config = repo.config()?;
        guards::refuse_valueless(&config, OP, &["user.name", "user.email", "i18n.commitencoding"])?;
        if let Some((_, reason)) = guards::unsupported_text_setting(&config)
            && reason.contains("commitEncoding")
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
    let mut oldest = &newest;
    let mut oldest_parent: Option<Oid> = Some(newest.id());
    while let Some(current) = oldest_parent
        && let Some(commit) = selected.iter().find(|c| c.id() == current)
    {
        oldest_parent = commit.parent_id(0).ok();
        oldest = commit;
        walked += 1;
    }
    if walked != commits.len() {
        return Err(consecutive());
    }
    cut_off::refuse_at_a_cut(oldest, OP)?;

    // the commits after the selection, newest first, on one first-parent line
    let mut replay: Vec<Replay> = Vec::new();
    if newest.id() != expected {
        if !leads_to(&repo, expected, newest.id(), cancel)? {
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
                id: next,
                tree: commit.tree_id(),
                message: plain_message(&commit, "the commit")?,
                author: commit.author().to_owned(),
                committer: commit.committer().to_owned(),
            });
            next = commit.parent_id(0).map_err(|e| super::fatal(&e))?;
        }
    }
    let config = crate::config_value::as_they_are(&repo)?;
    let author_ident = identity::resolve(git, &config, identity, Role::Author)?;
    let committer_ident = identity::resolve(git, &config, identity, Role::Committer)?;
    let author = identity::signature(git, Role::Author, &author_ident)?;
    let committer = identity::signature(git, Role::Committer, &committer_ident)?;
    let who = identity::reflog_committer(git, &config, None)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &["reference-transaction"])?;
    let signer = Signer::of_settings(git, &repo, &config, OP)?;
    let waiting = Waiting { progress, cancellable_after: false, cancel };

    // the objects: they are only reachable after the branch moves, so a failure here leaves nothing but unreferenced
    // objects
    let parent_commit = match oldest_parent {
        Some(id) => Some(repo.find_commit(id).map_err(|e| super::fatal(&e))?),
        None => None,
    };
    let newest_tree = repo.find_tree(newest.tree_id()).map_err(|e| super::fatal(&e))?;
    let parent_refs: Vec<&git2::Commit> = parent_commit.iter().collect();
    let new = NewCommit {
        author: &author,
        author_is_told: true,
        committer: &committer,
        message,
        tree: &newest_tree,
        parents: &parent_refs,
    };
    let mut created = signing::create_commit(&repo, signer.as_ref(), &new, false, waiting)
        .map_err(|error| not_squashed(error, None, message, &committer, signer.as_ref()))?;
    for entry in replay.iter().rev() {
        let tree = repo.find_tree(entry.tree).map_err(|e| super::fatal(&e))?;
        let previous = repo.find_commit(created).map_err(|e| super::fatal(&e))?;
        let new = NewCommit {
            author: &entry.author,
            // (as `git rebase` for the commits it only puts on another one)
            author_is_told: false,
            committer: &entry.committer,
            message: &entry.message,
            tree: &tree,
            parents: &[&previous],
        };
        created = signing::create_commit(&repo, signer.as_ref(), &new, false, waiting)
            .map_err(|error| not_squashed(error, Some(entry.id), &entry.message, &entry.committer, signer.as_ref()))?;
    }
    cancel.check()?;
    // taken only now: the signing program may have waited for a person for minutes
    let head_lock = HeadLock::take(&repo, OP)?;
    head_lock.verify(&HeadState::Branch { name: branch.to_string(), target: Some(expected) })?;
    verify_checkout(&repo, branch, expected)?;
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
