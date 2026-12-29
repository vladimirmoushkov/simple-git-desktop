//! `git commit --message <message>` without a Git program.
//!
//! The order, chosen so that hooks see what they see under `git commit` (test `hooks_see_what_they_see_under_git`):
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
//! 5. The commit is signed when `commit.gpgSign` is on (`signing`; no lock is held while the person's program runs, and
//!    nothing is committed when what is staged, HEAD or the merge in progress changed meanwhile). The commit object is
//!    written (author and committer from the environment or configuration, `GIT_*_DATE` honoured),
//!    then the branch (or a detached HEAD) is moved to it *with the value it had as the expected one*: a competing
//!    writer that moved it first makes this fail with nothing changed but an unreachable commit object. The reflog
//!    message is Git's (`commit:`, `commit (initial):`, `commit (merge):`).
//!    `reference-transaction` runs around that update. The merge in progress must still be the one the commit began
//!    with; its heads are reduced as Git reduces them.
//! 6. The merge state files are removed and `post-commit` runs. Then the changes come back that a merge has put aside.
//!
//! Cancelling is honoured up to the ref update; afterwards the commit exists and is reported as made. There is no
//! amend, no `--only` paths and no `-a` here: the app stages first and commits what is staged.

use super::guards::{self, comment_text};
use super::head::HeadLock;
use super::hooks::{HookRun, HookSet, RefTransaction, Strength, end_pseudo};
use super::identity::{self, Ident, Role};
use super::index_txn::IndexTxn;
use super::refs::{HeadState, moved, subject};
use super::signing::{self, NewCommit, Signer, Waiting};
use crate::ancestry::leads_to;
use crate::config_value::Choose as _;
use crate::errors::MATCH_LIMIT;
use crate::message_text::tidied;
use crate::model::{Identity, RepositoryLocation, RepositoryStatus};
use crate::object_id::Format;
use crate::parse::{look_again, refuse_other_operation};
use crate::process::{git_error, unsupported_error};
use crate::progress::Progress;
pub(crate) use crate::ref_store::ref_error;
use crate::ref_store::{self, Batch, Pseudo, pseudo_bytes, pseudo_is_set};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::{BTreeSet, HashSet};
use std::io::Read as _;
use std::path::Path;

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
    /// The state files that could not be removed, and what follows. The commit stands.
    pub notices: Vec<String>,
}

pub const ALL_HOOKS: [&str; 6] =
    ["pre-commit", "prepare-commit-msg", "commit-msg", "post-commit", "post-index-change", "reference-transaction"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cleanup {
    Whitespace,
    Strip,
    Verbatim,
    /// Of a message that is taken as if it had been edited: up to its scissors line, then as `Whitespace`.
    Scissors,
}

/// `commit.cleanup` as Git reads it: exactly `default`, `whitespace`, `strip`, `scissors` or `verbatim` (case matters),
/// anything else is `fatal: Invalid cleanup mode <value>`, exit 128, before anything is changed (`git commit` and
/// `git merge` alike; a cherry-pick only warns).
pub(super) fn check_cleanup_value(config: &git2::Config) -> Result<()> {
    if let Ok(value) = config.get_string("commit.cleanup")
        && !matches!(value.as_str(), "default" | "whitespace" | "strip" | "scissors" | "verbatim")
    {
        return Err(git_error(format!("fatal: Invalid cleanup mode {value}"), 128));
    }
    Ok(())
}

/// How a message that is given is cleaned: `scissors` cuts only one that is edited.
pub(super) fn cleanup_mode(config: &git2::Config) -> Result<Cleanup> {
    check_cleanup_value(config)?;
    match config.get_string("commit.cleanup") {
        Err(_) => Ok(Cleanup::Whitespace),
        Ok(value) => match value.as_str() {
            "strip" => Ok(Cleanup::Strip),
            "verbatim" => Ok(Cleanup::Verbatim),
            _ => Ok(Cleanup::Whitespace),
        },
    }
}

/// The text of a commit as Git records it: each byte that is not part of a UTF-8 character is taken for
/// Latin-1. Git's rules are stricter than Rust's: the code points U+FFFE, U+FFFF (of every plane) and U+FDD0 to U+FDEF
/// are no characters either, and their bytes are converted one by one.
pub(super) fn text_as_recorded(bytes: &[u8]) -> String {
    let not_a_character = |c: char| u32::from(c) & 0xfffe == 0xfffe || ('\u{fdd0}'..='\u{fdef}').contains(&c);
    let mut text = String::with_capacity(bytes.len());
    let add_valid = |text: &mut String, part: &str| {
        for c in part.chars() {
            if not_a_character(c) {
                let mut buffer = [0; 4];
                text.extend(c.encode_utf8(&mut buffer).bytes().map(char::from));
            } else {
                text.push(c);
            }
        }
    };
    for chunk in bytes.utf8_chunks() {
        add_valid(&mut text, chunk.valid());
        text.extend(chunk.invalid().iter().map(|&byte| char::from(byte)));
    }
    text
}

/// The message Git kept for the commit (`MERGE_MSG`).
fn kept_message(repo: &Repository) -> Result<Vec<u8>> {
    std::fs::read(repo.path().join("MERGE_MSG"))
        .map_err(|e| git_error(format!("fatal: could not read MERGE_MSG: {}", super::path_removal::reason(&e)), 128))
}

/// What follows the comment text in the line that cuts a message (`scissors`).
const SCISSORS: &str = " ------------------------ >8 ------------------------";

/// The message as it is recorded: tidied unless it is taken `Verbatim`, for `Strip` without the lines that begin with the
/// comment text. A scissors line is a line like any other but for `Scissors`. (tests: `the_message_is_recorded_as_git_records_it`)
pub(super) fn cleaned(repo: &Repository, text: &str, mode: Cleanup) -> Result<String> {
    if text.contains('\0') {
        return Err(git_error("error: a NUL byte in commit log message not allowed.", 128));
    }
    Ok(match mode {
        Cleanup::Verbatim => text.to_string(),
        Cleanup::Whitespace => tidied(text),
        Cleanup::Strip => {
            let comment = comment_text(&repo.config()?).unwrap_or_else(|| "#".to_string());
            let kept: String = text.split_inclusive('\n').filter(|line| !line.starts_with(&comment)).collect();
            tidied(&kept)
        }
        Cleanup::Scissors => {
            let line = comment_text(&repo.config()?).unwrap_or_else(|| "#".to_string()) + SCISSORS + "\n";
            tidied(&text.split_inclusive('\n').take_while(|one| *one != line).collect::<String>())
        }
    })
}

/// Whether a message is empty to Git: blanks, tabs and line ends only.
fn holds_nothing(message: &str) -> bool {
    message.trim_matches([' ', '\t', '\r', '\n']).is_empty()
}

pub(super) fn complete_line(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') { text.to_string() } else { format!("{text}\n") }
}

/// What Git writes to `COMMIT_EDITMSG` before it runs the hooks: the message with its whitespace cleaned up (trailing
/// blanks and blank lines at either end stripped, runs of blank lines made one) unless the cleanup is `verbatim`.
/// Comment lines stay: `strip` takes them out only of the commit's own message.
pub(super) fn editmsg_text(bytes: &[u8], mode: Cleanup) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        // the hooks get the bytes as they are: cleaned as Latin-1 text, in which each is one character (only ASCII
        // characters count for the cleaning)
        let latin1: String = bytes.iter().map(|&byte| char::from(byte)).collect();
        let cleaned = String::from_utf8(editmsg_text(latin1.as_bytes(), mode)).unwrap_or(latin1);
        return cleaned.chars().filter_map(|c| u8::try_from(u32::from(c)).ok()).collect();
    };
    match mode {
        Cleanup::Verbatim => complete_line(text),
        Cleanup::Whitespace | Cleanup::Strip | Cleanup::Scissors => tidied(text),
    }
    .into_bytes()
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

/// The line `<old> <new> <ref>` of a `reference-transaction` hook; no id is the zeros of the repository's format.
pub(crate) fn transaction_line(ids: Format, old: Option<Oid>, new: Option<Oid>, name: &str) -> Vec<u8> {
    let show = |id: Option<Oid>| id.unwrap_or(ids.zero());
    format!("{} {} {}\n", show(old), show(new), name).into_bytes()
}

impl Git {
    /// The message Git prepared for the commit of the merge in progress (`MERGE_MSG`), as `git commit` offers it in
    /// the editor: without its comment lines and without what follows a scissors line. `None` with no merge in
    /// progress, or with nothing left to offer.
    pub fn read_merge_message(&self, location: &RepositoryLocation) -> Result<Option<String>> {
        let git_dir = &location.git_directory;
        if location.worktree_path.is_none() || !git_dir.join("MERGE_HEAD").is_file() {
            return Ok(None);
        }
        // A message of more than this is no message to put into a text box.
        const LIMIT: u64 = 1 << 20;
        let mut bytes = Vec::new();
        match std::fs::File::open(git_dir.join("MERGE_MSG")) {
            Ok(file) => file.take(LIMIT + 1).read_to_end(&mut bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => Err(e),
        }
        .map_err(|e| git_error(format!("fatal: could not read MERGE_MSG: {e}"), 128))?;
        if bytes.len() as u64 > LIMIT {
            return Ok(None);
        }
        let repo = Repository::open(super::resolved_folder(git_dir)).map_err(|e| super::fatal(&e))?;
        // Git 2.45 takes a comment string of several characters. The two names are one setting: the last one wins.
        let mut comment = "#".to_string();
        let config = repo.config()?;
        if let Some(setting) = guards::comment_setting(&config).unsupported("Commit")?
            && let Ok(value) = setting.text()
            && !value.is_empty()
        {
            comment = value.to_string();
        }
        let text = text_as_recorded(&bytes);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        // With `auto` Git chooses a character that starts no line of the message, so only what it added itself can
        // be told from the message: from its scissors line, or from its list of conflicts, on.
        let mut from = 0;
        if comment == "auto" {
            let added = lines.iter().enumerate().rev().find_map(|(index, line)| {
                let line = line.trim_end();
                let mark = line.strip_suffix(SCISSORS).or_else(|| line.strip_suffix(" Conflicts:"))?;
                (mark.chars().count() == 1).then(|| (index, mark.to_string()))
            });
            (from, comment) = added.unwrap_or((lines.len(), comment));
        }
        let scissors = format!("{comment}{SCISSORS}");
        let kept: String = lines
            .iter()
            .enumerate()
            .take_while(|(_, line)| line.trim_end() != scissors)
            .filter(|(index, line)| *index < from || !line.starts_with(&comment))
            .map(|(_, line)| *line)
            .collect();
        let message = tidied(&kept);
        let message = message.trim_end();
        Ok((!message.is_empty()).then(|| message.to_string()))
    }
}

pub fn commit(
    git: &Git,
    location: &RepositoryLocation,
    request: &CommitRequest,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    commit_as_seen(git, location, request, None, cancel)
}

/// As `commit`. With `seen`, the status the person looked at, it is refused when another merge (or none, or another
/// operation) is in progress now, or when the checkout is on another branch.
pub fn commit_as_seen(
    git: &Git,
    location: &RepositoryLocation,
    request: &CommitRequest,
    seen: Option<&RepositoryStatus>,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    commit_with_progress(git, location, request, seen, None, cancel)
}

/// As `commit_as_seen`; `progress` hears when the person's signing program is waited for.
pub fn commit_with_progress(
    git: &Git,
    location: &RepositoryLocation,
    request: &CommitRequest,
    seen: Option<&RepositoryStatus>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    commit_cleaning(git, location, request, seen, None, progress, cancel)
}

/// The commit that continues a cherry-pick: with the message Git kept, which loses its comments whatever `commit.cleanup`
/// says (test `a_pick_that_stops_and_is_continued_records_gits_message`).
pub(super) fn commit_resolved_pick(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    commit_cleaning(git, location, &CommitRequest::default(), None, Some(Cleanup::Strip), progress, cancel)
}

/// `cleanup`: how the message is cleaned, in place of what the settings say.
fn commit_cleaning(
    git: &Git,
    location: &RepositoryLocation,
    request: &CommitRequest,
    seen: Option<&RepositoryStatus>,
    cleanup: Option<Cleanup>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CommitOutcome> {
    cancel.check()?;
    // 1. everything that can refuse, before a file is touched
    let repo = super::open_for_write(git, location, "commit")?;
    super::interrupted_merge::before_write(&repo, "commit")?;
    super::stopped_switch::before_write(git, &repo, cancel)?;
    let head = HeadState::read_to_write(&repo)?;
    // (all of them from before the first hook, as Git: tests/native_settings_one_state.rs)
    let config = crate::config_value::as_they_are(&repo)?;
    // (the message that Git kept is taken as if it had been edited: Git strips comments from it, or cuts it)
    let from_merge_msg = holds_nothing(&request.message);
    let edited = config.get_string("commit.cleanup").ok().filter(|_| from_merge_msg);
    let is_cut = edited.as_deref() == Some("scissors");
    guards::refuse_commit_settings(&repo, "commit", cleanup.is_some() || is_cut)?;
    guards::refuse_state_for_commit(&repo)?;
    // Inside a cherry-pick: the picked commit's author, and without a message of the caller's the one Git kept
    let pick = pick_in_progress(&repo)?;
    let ids = super::format_of(&repo)?;
    let merge_heads = merge_heads(&repo)?;
    if let Some(seen) = seen {
        refuse_other_operation(repo.path(), seen)?;
        refuse_other_branch(&head, seen)?;
    }
    if from_merge_msg && !(pick.is_some() && repo.path().join("MERGE_MSG").is_file()) {
        anyhow::bail!("A commit message is required.");
    }
    if from_merge_msg {
        // (read again after `pre-commit`, as Git does)
        kept_message(&repo)?;
    }
    let author_id = identity::resolve(git, &config, request.default_identity.as_ref(), Role::Author)?;
    let committer_id = identity::resolve(git, &config, request.default_identity.as_ref(), Role::Committer)?;
    let author = match &pick {
        Some(picked) => picked.author.clone(),
        None => identity::signature(git, Role::Author, &author_id)?,
    };
    let committer = identity::signature(git, Role::Committer, &committer_id)?;
    let mode = if let Some(cleanup) = cleanup {
        cleanup
    } else if is_cut {
        Cleanup::Scissors
    } else if from_merge_msg && edited.is_none() {
        Cleanup::Strip
    } else {
        cleanup_mode(&config)?
    };
    let mut hooks = HookSet::locate(git, &repo, "commit")?;
    hooks.ensure_runnable("commit", &ALL_HOOKS)?;
    let signer = Signer::of_settings(git, &repo, &config, "commit")?;
    let hook_environment = commit_environment(&repo);
    // Git exports the author (and, with an identity of the application, the committer) to every hook from
    // `pre-commit` on, whatever the environment held: the first `post-index-change` does not see them.
    let mut persistent: Vec<(String, String)> = vec![
        ("GIT_AUTHOR_NAME".into(), author.name().unwrap_or_default().to_string()),
        ("GIT_AUTHOR_EMAIL".into(), author.email().unwrap_or_default().to_string()),
        ("GIT_AUTHOR_DATE".into(), git_date(&author.when())),
    ];
    if let Some(identity) = request.default_identity.as_ref().filter(|i| i.is_complete()) {
        persistent.push(("GIT_COMMITTER_NAME".into(), identity.name.clone()));
        persistent.push(("GIT_COMMITTER_EMAIL".into(), identity.email.clone()));
    }
    let mut reported: Vec<HookRun> = Vec::new();
    drop(config);

    // 2. the index lock: tree objects, the cache tree, post-index-change
    let (rewritten, made) = {
        let mut txn = IndexTxn::begin_index_only(&repo, "commit")?;
        // In a sparse checkout every entry is compared with its file, as Git does before each commit. Whether that renews one
        // decides whether Git writes the index, and with it that files outside the checkout are there. (Elsewhere the entries
        // are left as they are: it makes no difference that a status sees.)
        let is_sparse = super::sparse::is_on(&txn.repo, "commit");
        let found = super::refresh::look_through(&txn, matches!(is_sparse, Ok(true)), &Default::default())
            .map_err(|e| super::fatal(&e))?;
        if found.has_conflicts {
            return Err(unmerged());
        }
        if is_sparse? {
            super::refresh::refresh_chosen(&mut txn, git, "commit", found.chosen).map_err(|e| super::fatal(&e))?;
        }
        super::marks::mark("files of a sparse checkout compared");
        // (flushed before the index names them, and before the first hook runs)
        let batch = super::flush::batch(&txn.repo);
        // An intent-to-add path has no content yet: the cache tree Git stores must not hold it, so the tree without it is made
        // from another index, and this one does not remember it.
        let tree = match found.has_intent_to_add {
            true => tree_without_intent_to_add(&txn.repo, &mut txn.index)?,
            false => txn.write_tree_unless(cancel)?,
        };
        batch.finish()?;
        super::marks::mark("trees made");
        let idle = txn.only_bits_cleared(false).map_err(|e| super::fatal(&e))?;
        // racily clean entries are compared with their files as `git add` would read them (line-end conversion included),
        // not as the bytes are: a converted file that did not change keeps its size, as in Git's index
        if !idle {
            super::staging::smudge_racy_entries(&mut txn, git, "commit").map_err(|e| super::fatal(&e))?;
        }
        let (rewritten, bytes) = if idle { txn.leave().map(|()| (false, None)) } else { txn.commit_if_changed_in() }
            .map_err(|e| super::fatal(&e))?;
        (rewritten, (tree, bytes))
    };
    cancel.check()?;
    if rewritten
        && let Some(run) =
            hooks.run("post-index-change", &["0".into(), "0".into()], None, &[], Strength::Reports, cancel)?
    {
        reported.push(run);
    }

    // 3. HEAD as it is now (Git has it before `pre-commit` runs; a hook that moves the branch makes the update below fail
    //    instead of being built on), then pre-commit, then the index as it is now
    let head = HeadState::read(&repo)?;
    if let Some(seen) = seen {
        refuse_other_branch(&head, seen)?;
    }
    let head_commit = match head.commit() {
        Some(id) => Some(repo.find_commit(id).map_err(|e| super::fatal(&e))?),
        None => None,
    };
    for (key, value) in &persistent {
        hooks.set_environment(key, value);
    }
    let hook = hooks.run("pre-commit", &[], None, &hook_environment, Strength::Aborts, cancel)?;
    // What is committed is what was staged under the lock. Only after a `pre-commit` hook that ran is the index looked at again,
    // as in Git (test `an_index_that_is_replaced_is_committed_only_after_a_pre_commit_hook`), and read again when the hook left
    // another one.
    let index_file = repo.path().join("index");
    let (tree, bytes) = made;
    let is_as_made = hook.is_none() || bytes.is_some_and(|bytes| super::index_txn::holds_exactly(&index_file, &bytes));
    let tree_id = if is_as_made {
        tree
    } else {
        let mut index = repo.read_index().map_err(|e| super::fatal(&e))?;
        if index.has_conflicts() {
            return Err(unmerged());
        }
        let batch = super::flush::batch(&repo);
        let tree = tree_without_intent_to_add(&repo, &mut index)?;
        batch.finish()?;
        tree
    };
    // the text Git starts the message from: the caller's, or the one it kept (`MERGE_MSG`)
    let start_text = if from_merge_msg { kept_message(&repo)? } else { request.message.clone().into_bytes() };
    let empty_tree = ids.empty_tree();
    let head_tree = head_commit.as_ref().map(|c| c.tree_id()).unwrap_or(empty_tree);
    if tree_id == head_tree && merge_heads.is_empty() {
        let place = match &head {
            HeadState::Branch { name, .. } => format!("On branch {name}\n"),
            HeadState::Detached(id) => format!("{}\n", detached_place(&repo, *id)),
        };
        let nothing = nothing_staged(git, location, &repo)?;
        // Git has written the message file by the time it finds that there is nothing to commit
        let _ = crate::written::write(repo.path().join("COMMIT_EDITMSG"), editmsg_text(&start_text, mode));
        if let Some(picked) = &pick {
            return Err(git_error(
                format!(
                    "{place}You are currently cherry-picking commit {}.\n  (all conflicts fixed: run \"git cherry-pick --continue\")\n  \
                     (use \"git cherry-pick --skip\" to skip this patch)\n  \
                     (use \"git cherry-pick --abort\" to cancel the cherry-pick operation)\n\n{}\n\
                     The previous cherry-pick is now empty, possibly due to conflict resolution.\n\
                     If you wish to commit it anyway, use:\n\n    git commit --allow-empty\n\n\
                     Otherwise, please use 'git cherry-pick --skip'",
                    &picked.id.to_string()[..7],
                    nothing
                ),
                1,
            ));
        }
        return Err(git_error(format!("{place}{nothing}"), 1));
    }

    // 4. the message file and its hooks
    step("commit:message")?;
    let message_path = repo.path().join("COMMIT_EDITMSG");
    crate::written::write(&message_path, editmsg_text(&start_text, mode))
        .map_err(|e| git_error(format!("fatal: could not write COMMIT_EDITMSG: {e}"), 128))?;
    // (Git compares with HEAD's tree here, after the message file and before its hooks. The empty tree is known without
    // being stored.)
    if head_tree != empty_tree && repo.find_tree(head_tree).is_err() {
        return Err(git_error("error: bad tree object HEAD", 128));
    }
    let shown = git_path(&repo, "COMMIT_EDITMSG");
    hooks.run(
        "prepare-commit-msg",
        &[shown.clone(), if from_merge_msg { "merge" } else { "message" }.into()],
        None,
        &hook_environment,
        Strength::Aborts,
        cancel,
    )?;
    hooks.run("commit-msg", &[shown], None, &hook_environment, Strength::Aborts, cancel)?;
    let raw = std::fs::read(&message_path)
        .map_err(|e| git_error(format!("fatal: could not read COMMIT_EDITMSG: {e}"), 128))?;
    let message = cleaned(&repo, &text_as_recorded(&raw), mode)?;
    if holds_nothing(&message) {
        return Err(git_error("Aborting commit due to empty commit message.", 1));
    }
    cancel.check()?;
    // a hook may have ended the merge, or begun one (Git, too, reads the heads after them)
    refuse_other_merge(&repo, &merge_heads)?;

    // 5. the commit object and the ref
    step("commit:object")?;
    let tree = repo.find_tree(tree_id).map_err(|e| super::fatal(&e))?;
    let mut parent_ids: Vec<Oid> = head_commit.iter().map(git2::Commit::id).collect();
    parent_ids.extend(&merge_heads);
    if !merge_heads.is_empty() && !is_no_ff(&repo)? {
        parent_ids = reduced(&repo, &parent_ids, cancel)?;
    }
    let parents: Vec<git2::Commit> =
        parent_ids.iter().map(|id| repo.find_commit(*id)).collect::<Result<_, _>>().map_err(|e| super::fatal(&e))?;
    let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
    let new = NewCommit {
        author: &author,
        author_is_told: true,
        committer: &committer,
        message: &message,
        tree: &tree,
        parents: &parent_refs,
    };
    let waiting = Waiting { progress, cancellable_after: true, cancel };
    let new_id =
        signing::create_commit(&repo, signer.as_ref(), &new, true, waiting).map_err(signing::fatal_if_not_signed)?;
    let label = if parents.is_empty() {
        "commit (initial)"
    } else if pick.is_some() {
        "commit (cherry-pick)"
    } else if !merge_heads.is_empty() {
        "commit (merge)"
    } else {
        "commit"
    };
    let reflog = format!("{label}: {}", subject(&message));
    let (ref_name, old) = match &head {
        HeadState::Branch { name, target } => (format!("refs/heads/{name}"), *target),
        HeadState::Detached(id) => ("HEAD".to_string(), Some(*id)),
    };
    // On a branch Git announces `preparing` with HEAD and the later states with the branch alone (`RefTransaction`)
    let transaction = match &head {
        HeadState::Branch { .. } => RefTransaction::head_update(old, new_id, &ref_name),
        HeadState::Detached(_) => RefTransaction::new(transaction_line(ids, old, Some(new_id), "HEAD")),
    };
    transaction.prepare(&mut hooks, cancel)?;
    // On a branch, HEAD must still be what it was when the commit started: its lock is held for the update, so
    // nobody can point it elsewhere between the check and the write.
    let batch = Batch::new("commit", &committer_id, &reflog).set(&ref_name, new_id, old);
    let still = step("commit:reference").and_then(|()| refuse_other_merge(&repo, &merge_heads));
    let updated = still.and_then(|()| match (&head, old) {
        (HeadState::Branch { .. }, _) => HeadLock::take(&repo, "commit").and_then(|lock| {
            lock.verify(&head)?;
            lock.update(&repo, &batch)
        }),
        (HeadState::Detached(_), Some(_)) => ref_store::update(&repo, &batch),
        (HeadState::Detached(_), None) => Err(moved("HEAD")),
    });
    if let Err(error) = updated {
        transaction.aborted(&mut hooks);
        return Err(error);
    }
    // From here the commit exists: nothing below fails the call.
    let _ = step("commit:state");
    if let Some(run) = transaction.committed(&mut hooks) {
        reported.push(run);
    }

    // 6. merge state, post-commit
    // a commit made while a cherry-pick of several commits is stopped on its last commit ends the pick, as
    // with Git: the folder goes with the pick head. Git's test is on the bytes of the todo
    // list: no line feed, or only one that ends the file (a blank line after it, or a todo that cannot be read, keeps
    // the folder)
    let mut notices = Vec::new();
    if pseudo_is_set(repo.path(), Pseudo::CherryPickHead).unwrap_or(false) && repo.path().join("sequencer").is_dir() {
        let finished = std::fs::read(repo.path().join("sequencer").join("todo"))
            .is_ok_and(|todo| todo.iter().position(|byte| *byte == b'\n').is_none_or(|eol| eol + 1 == todo.len()));
        if finished {
            notices.extend(super::state_files::end_sequence(repo.path(), super::state_files::PICK));
        }
    }
    notices.extend(super::state_files::end_merge(repo.path()));
    notices.extend(super::state_files::end_message(repo.path(), "SQUASH_MSG", "commit"));
    // (one that the hook keeps stays, and the commit stands, as with Git)
    for which in [Pseudo::CherryPickHead, Pseudo::AutoMerge] {
        let ended = end_pseudo(repo.path(), which, ids, &mut hooks, cancel);
        reported.extend(ended.err().as_ref().and_then(super::hooks::hook_failed).cloned().map(HookRun::from));
    }
    let _ = step("commit:end");
    if let Ok(Some(run)) = hooks.run("post-commit", &[], None, &hook_environment, Strength::Reports, cancel) {
        reported.push(run);
    }
    // (a cherry-pick that goes on brings them back at its end)
    if cleanup.is_none() {
        notices.extend(super::abort::bring_back(git, location, &repo, &mut hooks, cancel));
    }
    Ok(CommitOutcome {
        id: new_id.to_string(),
        branch: match head {
            HeadState::Branch { name, .. } => Some(name),
            HeadState::Detached(_) => None,
        },
        hooks: reported,
        notices,
    })
}

/// A named step of the commit, where a test can make it fail or die (`set_failpoint`).
fn step(name: &str) -> Result<()> {
    super::failpoint(name).map_err(|e| git_error(format!("fatal: {e}"), 128))
}

/// `@<seconds> <+|-><hhmm>`, how Git exports a date to a hook.
fn git_date(time: &git2::Time) -> String {
    let offset = time.offset_minutes();
    let sign = if offset < 0 { '-' } else { '+' };
    format!("@{} {sign}{:02}{:02}", time.seconds(), offset.abs() / 60, offset.abs() % 60)
}

const INTENT_TO_ADD: u16 = 1 << 13;

fn is_intent_to_add(entry: &git2::IndexEntry) -> bool {
    entry.flags_extended & INTENT_TO_ADD != 0
}

fn has_intent_to_add(index: &git2::Index) -> bool {
    // (looked at in their places: `iter` copies the path of each)
    match index.views() {
        Ok(mut views) => views.iter().any(|entry| entry.flags_extended() & INTENT_TO_ADD != 0),
        Err(_) => index.iter().any(|entry| is_intent_to_add(&entry)),
    }
}

/// The tree of the index as `git commit` commits it: a path added with `git add -N` is not part of it (the index
/// holds it as the empty blob, which `write_tree` would commit as an empty file).
pub(crate) fn tree_without_intent_to_add(repo: &Repository, index: &mut git2::Index) -> Result<Oid> {
    if !has_intent_to_add(index) {
        return super::index_tree::write(repo, index, false).map_err(|e| super::fatal(&e));
    }
    let mut clean = super::format_of(repo)?.new_index().map_err(|e| super::fatal(&e))?;
    for entry in index.iter().filter(|entry| !is_intent_to_add(entry)) {
        clean.add(&entry).map_err(|e| super::fatal(&e))?;
    }
    clean.write_tree_to(repo).map_err(|e| super::fatal(&e))
}

/// [`tree_without_intent_to_add`] of an index that is being edited.
pub(super) fn tree_of(txn: &mut IndexTxn) -> Result<Oid> {
    if has_intent_to_add(&txn.index) {
        return tree_without_intent_to_add(&txn.repo, &mut txn.index);
    }
    txn.write_tree().map_err(|e| super::fatal(&e))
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

/// The commit a single cherry-pick stopped on (`CHERRY_PICK_HEAD`) and its author.
struct Pick {
    id: Oid,
    author: git2::Signature<'static>,
}

fn pick_in_progress(repo: &Repository) -> Result<Option<Pick>> {
    let not_a_commit = || git_error("fatal: CHERRY_PICK_HEAD does not name a commit", 128);
    let bytes = match pseudo_bytes(repo.path(), Pseudo::CherryPickHead) {
        Ok(bytes) => bytes,
        // only a file that is not there means that no pick is in progress: the commit would get another author
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            let why = super::path_removal::reason(&e);
            return Err(git_error(format!("fatal: could not read CHERRY_PICK_HEAD: {why}"), 128));
        }
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| not_a_commit())?;
    let id = super::format_of(repo)?.parse(text.lines().next().unwrap_or("").trim()).map_err(|_| not_a_commit())?;
    let commit = repo.find_commit(id).map_err(|e| super::fatal(&e))?;
    let author = picked_author(&commit, "commit")?;
    Ok(Some(Pick { id, author }))
}

/// The author of a picked commit as Git records it again: from the character set the commit names, else as
/// [`text_as_recorded`]. A character set that is not converted here is refused by its name when the author needs it.
pub(super) fn picked_author(commit: &git2::Commit<'_>, operation: &str) -> Result<git2::Signature<'static>> {
    use crate::native::{Charset, charset_of, decode_text};
    let author = commit.author();
    let (name, email) = (author.name_bytes(), author.email_bytes());
    if name.is_ascii() && email.is_ascii() {
        return Ok(author.to_owned());
    }
    let convert = |bytes: &[u8]| match charset_of(commit)? {
        Charset::Utf8 => Some(text_as_recorded(bytes)),
        other => decode_text(other, bytes),
    };
    let (Some(name), Some(email)) = (convert(name), convert(email)) else {
        return Err(other_character_set(commit, operation, "an author"));
    };
    git2::Signature::new(&name, &email, &author.when()).map_err(|e| super::fatal(&e))
}

/// The message of a picked commit as UTF-8. One with bytes that are not in the character set it names (UTF-8 when it
/// names none) is refused: a pick that stops would have to keep those bytes in its files.
pub(super) fn picked_message(commit: &git2::Commit<'_>, operation: &str) -> Result<String> {
    use crate::native::{Charset, charset_of, decode_text};
    let bytes = commit.message_bytes();
    let refused = || other_character_set(commit, operation, "a message");
    match charset_of(commit).ok_or_else(refused)? {
        Charset::Utf8 => std::str::from_utf8(bytes).map(str::to_string).map_err(|_| refused()),
        other => decode_text(other, bytes).ok_or_else(refused),
    }
}

fn other_character_set(commit: &git2::Commit<'_>, operation: &str, what: &str) -> anyhow::Error {
    let set = commit.message_encoding().ok().flatten().unwrap_or("UTF-8").to_string();
    crate::process::unsupported_error(
        operation.to_string(),
        format!("{} has {what} that cannot be read as {set}; nothing was changed", commit.id()),
    )
}

/// The button names the branch the commit goes to: a checkout that is on another one now is not committed to. (A name that
/// is not text is not in a status.)
fn refuse_other_branch(head: &HeadState, seen: &RepositoryStatus) -> Result<()> {
    let now = match head {
        HeadState::Branch { name, .. } if name.contains(char::REPLACEMENT_CHARACTER) => return Ok(()),
        HeadState::Branch { name, .. } => Some(name),
        HeadState::Detached(_) => None,
    };
    if now == seen.branch.as_ref() {
        return Ok(());
    }
    let shown = |branch: Option<&String>| branch.map_or("no branch".to_string(), |name| format!("'{name}'"));
    Err(look_again(&format!(
        "The checkout is on {} now, and was on {} when the changes were shown.",
        shown(now),
        shown(seen.branch.as_ref())
    )))
}

/// Refuses when `MERGE_HEAD` is not what it was when the commit began. Git stops when a hook has removed it; it takes
/// another merge's heads, and passes over a merge that has begun: both would record what nobody looked at.
fn refuse_other_merge(repo: &Repository, before: &[Oid]) -> Result<()> {
    let now = merge_heads(repo)?;
    if now == before {
        return Ok(());
    }
    Err(look_again(if now.is_empty() {
        "The merge in progress has ended while the commit was made."
    } else if before.is_empty() {
        "A merge has begun while the commit was made."
    } else {
        "The merge in progress has changed while the commit was made."
    }))
}

/// `MERGE_MODE` says that the merge was asked for with `--no-ff`: the commit then keeps every parent.
fn is_no_ff(repo: &Repository) -> Result<bool> {
    match std::fs::read(repo.path().join("MERGE_MODE")) {
        Ok(mode) => Ok(mode == b"no-ff"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(git_error(format!("fatal: could not read MERGE_MODE: {e}"), 128)),
    }
}

/// `parents` without those that another one already contains, and each once, in their order (as `git merge` records
/// them).
fn reduced(repo: &Repository, parents: &[Oid], cancel: &Cancel) -> Result<Vec<Oid>> {
    let mut kept = Vec::new();
    for (at, id) in parents.iter().enumerate() {
        let mut needed = !parents[..at].contains(id);
        for other in parents.iter().filter(|other| *other != id) {
            needed = needed && !leads_to(repo, *other, *id, cancel)?;
        }
        if needed {
            kept.push(*id);
        }
    }
    Ok(kept)
}

/// The commits a merge in progress brings in (none when there is no `MERGE_HEAD`). Each line becomes a parent, so one that
/// is not understood stops the commit: a merge committed without it would lose that side for good. Git also takes what
/// it can resolve to a commit (a shortened id, a name), which no Git writes there: refused by name.
fn merge_heads(repo: &Repository) -> Result<Vec<Oid>> {
    let text = match std::fs::read(repo.path().join("MERGE_HEAD")) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(git_error(format!("fatal: could not open MERGE_HEAD for reading: {e}"), 128)),
    };
    // (Git makes an ordinary commit of it)
    if text.trim().is_empty() {
        return Err(git_error(
            "fatal: MERGE_HEAD is empty, so what the merge in progress merges is not known. Nothing was committed. Abort \
             the merge and start it again.",
            128,
        ));
    }
    let ids = super::format_of(repo)?;
    text.lines()
        .map(|line| {
            let line = line.trim();
            if let Ok(id) = ids.parse(line)
                && repo.find_commit(id).is_ok()
            {
                return Ok(id);
            }
            // (Git 2.56 reads an id with more digits behind it as that id, Git 2.34 does not)
            let digits = line.bytes().all(|byte| byte.is_ascii_hexdigit());
            let longer = digits && line.get(..ids.hex_len()).is_some_and(|id| repo.revparse_single(id).is_ok());
            if longer || repo.revparse_single(line).is_ok_and(|object| object.peel_to_commit().is_ok()) {
                return Err(crate::process::unsupported_error(
                    "commit",
                    format!("MERGE_HEAD has '{line}', which is not the full id of a commit; nothing was changed"),
                ));
            }
            Err(git_error(format!("fatal: Corrupt MERGE_HEAD file ({line})"), 128))
        })
        .collect()
}

#[allow(dead_code)]
fn author_for_tests(ident: &Ident) -> String {
    format!("{} <{}>", ident.name, ident.email)
}

/// What `git commit` prints below the "On branch" line when nothing is staged: the files that changed or are new, and the
/// closing sentence that says which of the three cases it is (a clean tree, only new files, changes not staged). The rows
/// are those of the status the app shows, so a `!` line of a `.gitignore` counts here as it does there.
fn nothing_staged(git: &Git, location: &RepositoryLocation, repo: &Repository) -> Result<String> {
    let refused =
        |reason: &str| crate::errors::tells_match_limit(reason).then(|| unsupported_error("commit", MATCH_LIMIT));
    let status = match crate::native::read_status(git, location) {
        Ok(status) => status,
        Err(decline) => return refused(decline.reason()).map_or(Ok("nothing to commit".to_string()), Err),
    };
    if let Some(refusal) = status.unread.iter().find_map(|unread| refused(&unread.reason)) {
        return Err(refusal);
    }
    if status.changes.is_empty() && status.unread.is_empty() {
        return Ok("nothing to commit, working tree clean".to_string());
    }
    let mut changed: Vec<(String, &str)> = Vec::new();
    let mut new: Vec<String> = Vec::new();
    let mut known = status.unread.is_empty();
    for change in status.changes {
        if change.is_untracked {
            new.push(change.path);
            continue;
        }
        let plain =
            change.index_code == '.' && change.old_path.is_none() && !change.is_unmerged && !change.is_submodule;
        match change.worktree_code {
            'D' if plain => changed.push((change.path, "deleted:    ")),
            'T' if plain => changed.push((change.path, "typechange: ")),
            'M' if plain => changed.push((change.path, "modified:   ")),
            // intent-to-add, a submodule or something else Git words differently: say less, not something wrong
            _ => known = false,
        }
    }
    let untracked = if known && !new.is_empty() { with_whole_folders(repo, new)? } else { BTreeSet::new() };
    if !known {
        return Ok("nothing to commit".to_string());
    }
    let mut text = String::new();
    if !changed.is_empty() {
        let removal = changed.iter().any(|(_, label)| label.starts_with("deleted"));
        text.push_str(&format!(
            "Changes not staged for commit:\n  (use \"git add{} <file>...\" to update what will be committed)\n  \
             (use \"git restore <file>...\" to discard changes in working directory)\n",
            if removal { "/rm" } else { "" }
        ));
        for (path, label) in &changed {
            text.push_str(&format!("\t{label}{path}\n"));
        }
        text.push('\n');
    }
    if !untracked.is_empty() {
        text.push_str("Untracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n");
        for path in &untracked {
            text.push_str(&format!("\t{path}\n"));
        }
        text.push('\n');
    }
    if changed.is_empty() {
        text.push_str("nothing added to commit but untracked files present (use \"git add\" to track)");
    } else {
        text.push_str("no changes added to commit (use \"git add\" and/or \"git commit -a\")");
    }
    Ok(text)
}

/// New files as `git status` lists them without an option: a folder that holds no tracked file is one line, `folder/`.
fn with_whole_folders(repo: &Repository, files: Vec<String>) -> Result<BTreeSet<String>> {
    let index = repo.index().map_err(|e| super::fatal(&e))?;
    let folders = |path: &str| path.match_indices('/').map(|(at, _)| at).collect::<Vec<_>>();
    let mut tracked: HashSet<Vec<u8>> = HashSet::new();
    for entry in index.iter() {
        for (at, _) in entry.path.iter().enumerate().rev().filter(|(_, byte)| **byte == b'/') {
            if !tracked.insert(entry.path[..at].to_vec()) {
                break;
            }
        }
    }
    let shown = |path: String| {
        let whole = folders(&path).into_iter().find(|at| !tracked.contains(&path.as_bytes()[..*at]));
        whole.map_or(path.clone(), |at| path[..=at].to_string())
    };
    Ok(files.into_iter().map(shown).collect())
}

/// Git's "HEAD detached at <name>" (the head is where the last `checkout` put it) or "HEAD detached from <name>" (it
/// has moved since), found in the reflog of HEAD. The name is the branch or tag that was checked out when it still
/// names that commit, else the abbreviated id. Without a `checkout` entry Git says "Not currently on any branch.".
fn detached_place(repo: &Repository, head: Oid) -> String {
    let Some((target, checked_out)) = last_checkout(repo) else { return "Not currently on any branch.".to_string() };
    let abbreviated = |id: Oid| {
        repo.find_object(id, None)
            .and_then(|object| object.short_id())
            .ok()
            .and_then(|buffer| buffer.as_str().map(str::to_owned).ok())
            .unwrap_or_else(|| id.to_string()[..7].to_string())
    };
    let name = named_commit(repo, &target, checked_out).unwrap_or_else(|| abbreviated(checked_out));
    format!("HEAD detached {} {name}", if head == checked_out { "at" } else { "from" })
}

/// The newest "checkout: moving from <a> to <b>" entry of the reflog of HEAD: `<b>`, and the commit it left HEAD at.
fn last_checkout(repo: &Repository) -> Option<(String, Oid)> {
    let reflog = repo.reflog("HEAD").ok()?;
    reflog.iter().find_map(|entry| {
        let message = entry.message().ok()??;
        let target = message.strip_prefix("checkout: moving from ")?.split_once(" to ")?.1;
        Some((target.to_string(), entry.id_new()))
    })
}

/// `target` read as a short name (gitrevisions(7)) when exactly one reference answers to it and that reference is
/// `commit` (a tag peeled).
fn named_commit(repo: &Repository, target: &str, commit: Oid) -> Option<String> {
    let rules = [
        target.to_string(),
        format!("refs/{target}"),
        format!("refs/tags/{target}"),
        format!("refs/heads/{target}"),
        format!("refs/remotes/{target}"),
        format!("refs/remotes/{target}/HEAD"),
    ];
    let mut found: Vec<git2::Reference> = Vec::new();
    for rule in &rules {
        if let Ok(reference) = repo.find_reference(rule) {
            found.push(reference);
        }
    }
    let [reference] = found.as_slice() else { return None };
    if reference.peel_to_commit().ok()?.id() != commit {
        return None;
    }
    // (Git names the reference a symbolic one leads to: `origin` is `refs/remotes/origin/main`)
    let resolved = reference.resolve().ok()?;
    let full = resolved.name().ok()?;
    // as `git status` writes it: a tag or a remote-tracking branch without its prefix, a local branch
    // (`refs/heads/side`) as it is; `HEAD` itself names nothing
    if !full.starts_with("refs/") {
        return None;
    }
    let name = full.strip_prefix("refs/tags/").or_else(|| full.strip_prefix("refs/remotes/")).unwrap_or(full);
    Some(name.to_string())
}
