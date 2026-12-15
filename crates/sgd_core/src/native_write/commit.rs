//! `git commit --message <message>` without a Git program.
//!
//! The order is Git's (`builtin/commit.c`), with what is observable kept and the rest left out:
//!
//! 1. Before anything is written: the message is not blank; the settings that would make the commit differ from
//!    Git's are refused (`guards`); the repository is not in a rebase, cherry-pick or revert; author and committer are
//!    resolved (a missing identity is Git's "Author identity unknown", never a guess); an active hook with no `sh`
//!    refuses.
//! 2. The index lock is taken, the tree is written (an unmerged index is Git's error), and the index is rewritten when
//!    that changed its bytes (the cache tree Git also stores), which fires `post-index-change`; the lock is released.
//! 3. `pre-commit`, then the index is read again (the hook may have staged files) and its tree is the commit's tree.
//!    A tree equal to HEAD's, outside a merge, is "nothing to commit".
//! 4. The message goes to `COMMIT_EDITMSG`; `prepare-commit-msg` (`message`) and `commit-msg` may rewrite it; it is
//!    read back and cleaned up (`commit.cleanup`).
//! 5. The commit object is written (author and committer from the environment or configuration, `GIT_*_DATE` honoured),
//!    then the branch (or a detached HEAD) is moved to it *with the value it had as the expected one*: a competing
//!    writer that moved it first makes this fail with nothing changed but an unreachable commit object. The reflog
//!    message is Git's (`commit:`, `commit (initial):`, `commit (merge):`).
//!    `reference-transaction` runs around that update.
//! 6. The merge state files are removed and `post-commit` runs.
//!
//! Cancelling is honoured up to the ref update; afterwards the commit exists and is reported as made. There is no
//! amend, no `--only` paths and no `-a` here: the app stages first and commits what is staged.

use super::guards::{self, comment_char};
use super::hooks::{HookRun, HookSet, Strength};
use super::identity::{self, Ident, ReflogIdentity, Role};
use super::index_txn::IndexTxn;
use super::refs::{HeadState, moved, subject};
use crate::model::{Identity, RepositoryLocation};
use crate::process::git_error;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{ErrorCode, Oid, Repository};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct CommitRequest {
    pub message: String,
    /// The identity chosen in the app. When complete it is author and committer, over everything else.
    pub default_identity: Option<Identity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutcome {
    pub id: String,
    pub branch: Option<String>,
    /// What the hooks that only report did (a failing `post-commit` is here, the commit stands).
    pub hooks: Vec<HookRun>,
}

pub const ALL_HOOKS: [&str; 6] =
    ["pre-commit", "prepare-commit-msg", "commit-msg", "post-commit", "post-index-change", "reference-transaction"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cleanup {
    Whitespace,
    Strip,
    Verbatim,
}

fn cleanup_mode(repo: &Repository) -> Result<Cleanup> {
    let config = repo.config()?;
    match config.get_string("commit.cleanup") {
        Err(_) => Ok(Cleanup::Whitespace),
        Ok(value) => match value.to_ascii_lowercase().as_str() {
            "default" | "whitespace" => Ok(Cleanup::Whitespace),
            "strip" => Ok(Cleanup::Strip),
            "verbatim" => Ok(Cleanup::Verbatim),
            _ => Err(git_error(format!("fatal: Invalid cleanup mode {value}"), 128)),
        },
    }
}

/// `strbuf_stripspace`, with comment lines removed for `Strip`.
fn cleaned(repo: &Repository, text: &str, mode: Cleanup) -> Result<String> {
    match mode {
        Cleanup::Verbatim => Ok(text.to_string()),
        Cleanup::Whitespace => git2::message_prettify(text, None).map_err(|e| super::fatal(&e)),
        Cleanup::Strip => {
            let config = repo.config()?;
            let comment = comment_char(&config).unwrap_or(b'#');
            git2::message_prettify(text, Some(comment)).map_err(|e| super::fatal(&e))
        }
    }
}

fn complete_line(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') { text.to_string() } else { format!("{text}\n") }
}

/// How a path inside the Git folder is written in a hook's arguments: relative (`.git/COMMIT_EDITMSG`) in an
/// ordinary checkout, absolute in a linked worktree, as Git shows them.
pub(crate) fn git_path(repo: &Repository, name: &str) -> String {
    let dir = repo.path();
    let workdir = repo.workdir();
    let relative = workdir.is_some_and(|w| w.join(".git").is_dir() && same(&w.join(".git"), dir));
    let full = dir.join(name);
    if relative { format!(".git/{name}") } else { full.to_string_lossy().replace('\\', "/") }
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

pub(crate) fn commit_environment(repo: &Repository) -> Vec<(String, String)> {
    vec![("GIT_INDEX_FILE".into(), git_path(repo, "index")), ("GIT_EDITOR".into(), ":".into())]
}

/// Maps a failed ref update to Git's wording or to a held lock.
pub(crate) fn ref_error(operation: &str, repo: &Repository, name: &str, error: git2::Error) -> anyhow::Error {
    if super::is_locked(&error) {
        return super::lock_error(operation, format!("{}.lock", name));
    }
    match error.code() {
        ErrorCode::Modified | ErrorCode::Exists | ErrorCode::NotFound => {
            let _ = repo;
            moved(name)
        }
        _ => super::fatal(&error),
    }
}

pub(crate) fn zero() -> String {
    "0".repeat(40)
}

pub(crate) fn transaction_line(old: Option<Oid>, new: Option<Oid>, name: &str) -> Vec<u8> {
    let show = |id: Option<Oid>| id.map(|i| i.to_string()).unwrap_or_else(zero);
    format!("{} {} {}\n", show(old), show(new), name).into_bytes()
}

pub fn commit(
    git: &Git,
    location: &RepositoryLocation,
    request: &CommitRequest,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    if request.message.trim().is_empty() {
        anyhow::bail!("A commit message is required.");
    }
    cancel.check()?;
    // 1. everything that can refuse, before a file is touched
    let repo = super::open_for_write(git, location, "commit")?;
    guards::refuse_commit_settings(&repo, "commit")?;
    guards::refuse_state_for_commit(&repo)?;
    let config = repo.config()?;
    let author_id = identity::resolve(git, &config, request.default_identity.as_ref(), Role::Author)?;
    let committer_id = identity::resolve(git, &config, request.default_identity.as_ref(), Role::Committer)?;
    let author = identity::signature(git, Role::Author, &author_id)?;
    let committer = identity::signature(git, Role::Committer, &committer_id)?;
    let mode = cleanup_mode(&repo)?;
    let mut hooks = HookSet::locate(git, &repo);
    hooks.ensure_runnable("commit", &ALL_HOOKS)?;
    let workdir = location.worktree_path.clone().expect("checked by open_for_write");
    let mut hook_environment = commit_environment(&repo);
    if let Some(identity) = request.default_identity.as_ref().filter(|i| i.is_complete()) {
        for (key, value) in [
            ("GIT_AUTHOR_NAME", &identity.name),
            ("GIT_AUTHOR_EMAIL", &identity.email),
            ("GIT_COMMITTER_NAME", &identity.name),
            ("GIT_COMMITTER_EMAIL", &identity.email),
        ] {
            hook_environment.push((key.to_string(), value.clone()));
        }
    }
    let mut reported: Vec<HookRun> = Vec::new();
    drop(config);
    drop(repo);

    // 2. the index lock: tree objects, the cache tree, post-index-change
    let rewritten = {
        let mut txn = IndexTxn::begin_retry(&workdir, "commit", Duration::from_millis(0))?;
        if txn.index.has_conflicts() {
            return Err(unmerged());
        }
        txn.index.write_tree().map_err(|e| super::fatal(&e))?;
        txn.commit_if_changed().map_err(|e| super::fatal(&e))?
    };
    cancel.check()?;
    let repo = Repository::open(&workdir).map_err(|e| super::fatal(&e))?;
    if rewritten
        && let Some(run) =
            hooks.run("post-index-change", &["0".into(), "0".into()], None, &[], Strength::Reports, cancel)?
    {
        reported.push(run);
    }

    // 3. pre-commit, then the index as it is now
    hooks.run("pre-commit", &[], None, &hook_environment, Strength::Aborts, cancel)?;
    let tree_id = {
        let mut index = repo.index().map_err(|e| super::fatal(&e))?;
        index.read(true).map_err(|e| super::fatal(&e))?;
        if index.has_conflicts() {
            return Err(unmerged());
        }
        index.write_tree().map_err(|e| super::fatal(&e))?
    };
    let head = HeadState::read(&repo)?;
    let head_commit = match head.commit() {
        Some(id) => Some(repo.find_commit(id).map_err(|e| super::fatal(&e))?),
        None => None,
    };
    let merge_heads = merge_heads(&repo);
    let empty_tree = Oid::from_str("4b825dc642cb6eb9a060e54bf8d69288fbee4904").unwrap();
    let head_tree = head_commit.as_ref().map(|c| c.tree_id()).unwrap_or(empty_tree);
    if tree_id == head_tree && merge_heads.is_empty() {
        let place = match &head {
            HeadState::Branch { name, .. } => format!("On branch {name}\n"),
            HeadState::Detached(_) => "HEAD detached\n".to_string(),
        };
        return Err(git_error(format!("{place}nothing to commit"), 1));
    }

    // 4. the message file and its hooks
    let message_path = repo.path().join("COMMIT_EDITMSG");
    std::fs::write(&message_path, complete_line(&request.message))
        .map_err(|e| git_error(format!("fatal: could not write COMMIT_EDITMSG: {e}"), 128))?;
    let shown = git_path(&repo, "COMMIT_EDITMSG");
    hooks.run(
        "prepare-commit-msg",
        &[shown.clone(), "message".into()],
        None,
        &hook_environment,
        Strength::Aborts,
        cancel,
    )?;
    hooks.run("commit-msg", &[shown], None, &hook_environment, Strength::Aborts, cancel)?;
    let raw = std::fs::read(&message_path)
        .map_err(|e| git_error(format!("fatal: could not read COMMIT_EDITMSG: {e}"), 128))?;
    let Ok(raw) = String::from_utf8(raw) else {
        return Err(crate::process::unsupported_error(
            "commit",
            "a hook wrote a commit message that is not UTF-8, which cannot be committed here".to_string(),
        ));
    };
    let message = cleaned(&repo, &raw, mode)?;
    if message.trim().is_empty() {
        return Err(git_error("Aborting commit due to empty commit message.", 1));
    }
    cancel.check()?;

    // 5. the commit object and the ref
    let tree = repo.find_tree(tree_id).map_err(|e| super::fatal(&e))?;
    let mut parents: Vec<git2::Commit> = Vec::new();
    parents.extend(head_commit);
    for id in &merge_heads {
        parents.push(repo.find_commit(*id).map_err(|e| super::fatal(&e))?);
    }
    let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
    let new_id = repo.commit(None, &author, &committer, &message, &tree, &parent_refs).map_err(|e| super::fatal(&e))?;
    let label = if parents.is_empty() {
        "commit (initial)"
    } else if parents.len() > 1 {
        "commit (merge)"
    } else {
        "commit"
    };
    let reflog = format!("{label}: {}", subject(&message));
    let (ref_name, old) = match &head {
        HeadState::Branch { name, target } => (format!("refs/heads/{name}"), *target),
        HeadState::Detached(id) => ("HEAD".to_string(), Some(*id)),
    };
    let _identity = ReflogIdentity::apply(&repo, &committer_id)?;
    // Git lists HEAD first (its old value unknown, shown as zeros) when HEAD is on the branch being updated.
    let line = match &head {
        HeadState::Branch { .. } => {
            let mut line = transaction_line(None, Some(new_id), "HEAD");
            line.extend(transaction_line(old, Some(new_id), &ref_name));
            line
        }
        HeadState::Detached(_) => transaction_line(old, Some(new_id), "HEAD"),
    };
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
    let updated = match old {
        Some(old) => repo.reference_matching(&ref_name, new_id, true, old, &reflog).map(drop),
        None => repo.reference(&ref_name, new_id, false, &reflog).map(drop),
    };
    if let Err(error) = updated {
        let _ = hooks.run(
            "reference-transaction",
            &["aborted".into()],
            Some(&line),
            &[],
            Strength::Reports,
            &Cancel::new(),
        );
        return Err(ref_error("commit", &repo, &ref_name, error));
    }
    // From here the commit exists: nothing below fails the call.
    let uncancellable = Cancel::new();
    if let Ok(Some(run)) =
        hooks.run("reference-transaction", &["committed".into()], Some(&line), &[], Strength::Reports, &uncancellable)
    {
        reported.push(run);
    }

    // 6. merge state, post-commit
    for name in ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "MERGE_RR", "AUTO_MERGE", "SQUASH_MSG"] {
        let _ = std::fs::remove_file(repo.path().join(name));
    }
    if let Ok(Some(run)) = hooks.run("post-commit", &[], None, &hook_environment, Strength::Reports, cancel) {
        reported.push(run);
    }
    Ok(CommitOutcome {
        id: new_id.to_string(),
        branch: match head {
            HeadState::Branch { name, .. } => Some(name),
            HeadState::Detached(_) => None,
        },
        hooks: reported,
    })
}

fn unmerged() -> anyhow::Error {
    git_error(
        "error: Committing is not possible because you have unmerged files.\n\
         hint: Fix them up in the work tree, and then use 'git add/rm <file>'\n\
         hint: as appropriate to mark resolution and make a commit.\n\
         fatal: Exiting because of an unresolved conflict.",
        128,
    )
}

fn merge_heads(repo: &Repository) -> Vec<Oid> {
    std::fs::read_to_string(repo.path().join("MERGE_HEAD"))
        .map(|text| text.lines().filter_map(|line| Oid::from_str(line.trim()).ok()).collect())
        .unwrap_or_default()
}

#[allow(dead_code)]
fn author_for_tests(ident: &Ident) -> String {
    format!("{} <{}>", ident.name, ident.email)
}
