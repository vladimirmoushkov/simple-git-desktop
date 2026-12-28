//! The fast-forward of a pull: what `git pull --ff-only --no-rebase` does after its fetch when the branch is behind. The
//! branch, the index and the working folder move to the fetched commit, as Git's `merge --ff-only` moves them.
//!
//! Every file that is replaced or removed goes through lane C's guard and writer (`native_write::worktree_guard`,
//! `worktree_writer`), never through a libgit2 checkout of existing files; the index is written through an `IndexTxn`;
//! the owner file and the lock files are the switch's. What cannot be proven safe is refused by name before any file,
//! reference or log changes: a refusal leaves the repository exactly as the fetch left it (the fetch's own references
//! stay updated, as in Git).
//!
//! **Order** (Git's, with one difference): `ORIG_HEAD` (before anything is looked at, so a refusal for local changes,
//! untracked files or a locked index leaves it behind, as in Git), the files and the index (`post-index-change`), `HEAD`
//! and the branch with their reflogs, `post-merge`. Where Git announces the update of `HEAD` and the branch to
//! `reference-transaction` after the files have changed, this engine announces `prepared` before the first file, so that
//! a hook that refuses (or a cancel) leaves the files and the branch as they were.

use crate::config_value::{self, Choose};
use crate::lfs::bring;
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::commit::transaction_line;
use crate::native_write::hooks::{HookSet, Strength};
use crate::native_write::identity::{self, Ident};
use crate::native_write::index_txn::{IndexTxn, SeenIndex};
use crate::native_write::lock_owner::SwitchOwner;
use crate::native_write::refs::{HeadState, moved};
use crate::native_write::sparse_move::{self, Border, Conflicts, touched};
use crate::native_write::worktree_guard::{self, MoveRequest, Wording};
use crate::native_write::{self, guards, head::HeadLock, worktree_writer};
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use crate::ref_store::{self, Batch, Pseudo, pseudo_exists};
use crate::{Cancel, Git, model::RepositoryLocation};
use anyhow::Result;
use git2::{Oid, Repository, RepositoryState};

const OP: &str = "pull";
pub(crate) const HOOKS: [&str; 3] = ["reference-transaction", "post-merge", "post-index-change"];

/// Git's words for a merge.
const MERGE: Wording = Wording {
    verb: "merge",
    keep_advice: "Please commit your changes or stash them before you merge.",
    move_advice: "Please move or remove them before you merge.",
    spelling_advice: crate::native_write::worktree_guard::RENAME_IT,
    during: "the branch was being brought up to date",
    submodule_gone: None,
    working_file_attributes_first: false,
    whole_folder: false,
};

/// What is moved: the checked-out branch `branch`, from `head` to `target`, which descends from it.
pub(crate) struct Move<'a> {
    pub git: &'a Git,
    pub location: &'a RepositoryLocation,
    pub branch: &'a str,
    pub head: Oid,
    pub target: Oid,
    /// What Git's `GIT_REFLOG_ACTION` is for this pull ("pull --ff-only --no-rebase"): the reflog text is `<action>: Fast-forward`.
    pub action: &'a str,
    pub cancel: &'a Cancel,
}

/// A fast-forward that a pull has decided on after its fetch. When it needs large files first, it begins again with this, and
/// the fetch is not repeated.
pub(crate) struct Going {
    pub branch: String,
    pub head: Oid,
    pub target: Oid,
    pub action: String,
    /// What the fetch had to say.
    pub notes: Vec<String>,
}

const STAYS: &str = "the remote's commits were fetched, and your files and your branch are unchanged";

/// Refuses to go on after a download when the branch is no longer where the pull decided.
pub(crate) fn refuse_moved(repo: &Repository, going: &Going) -> Result<()> {
    match HeadState::read(repo)? {
        HeadState::Branch { name, target: Some(id) } if name == going.branch && id == going.head => Ok(()),
        _ => Err(git_error(
            format!(
                "fatal: Another program moved '{}', or switched to another branch, while the large files were downloaded. The \
                 remote's commits were fetched, and the pull changed nothing else. Pull again to go on.",
                going.branch
            ),
            128,
        )),
    }
}

/// What Git checks before it fetches: unmerged files and an unfinished merge (`git pull` itself, with its words), and whether
/// `submodule.recurse` can be read.
pub(crate) fn refuse_before_fetch(repo: &Repository) -> Result<()> {
    let hints = repo.config().ok().and_then(|config| config.get_bool("advice.resolveconflict").ok()).unwrap_or(true);
    let hint = |text: &str| if hints { format!("{text}\n") } else { String::new() };
    if repo.index().map(|index| index.has_conflicts()).unwrap_or(false) {
        return Err(git_error(
            format!(
                "error: Pulling is not possible because you have unmerged files.\n{}{}fatal: Exiting because of an \
                 unresolved conflict.",
                hint("hint: Fix them up in the work tree, and then use 'git add/rm <file>'"),
                hint("hint: as appropriate to mark resolution and make a commit."),
            ),
            128,
        ));
    }
    if repo.path().join("MERGE_HEAD").exists() {
        return Err(git_error(
            format!(
                "error: You have not concluded your merge (MERGE_HEAD exists).\n{}fatal: Exiting because of unfinished merge.",
                hint("hint: Please, commit your changes before merging."),
            ),
            128,
        ));
    }
    // (a word that Git does not know stops its pull here, too)
    config_value::flag(&repo.config()?, "submodule.recurse").unsupported(OP)?;
    Ok(())
}

/// Git's `merge` stops at an unfinished cherry-pick, whether there is something to merge or not.
pub(crate) fn refuse_cherry_pick(repo: &Repository) -> Result<()> {
    if pseudo_exists(repo.path(), Pseudo::CherryPickHead) {
        // the second line is advice (`advice.resolveConflict`)
        let hints =
            repo.config().ok().and_then(|config| config.get_bool("advice.resolveconflict").ok()).unwrap_or(true);
        return Err(git_error(
            format!(
                "fatal: You have not concluded your cherry-pick (CHERRY_PICK_HEAD exists).{}",
                if hints { "\nPlease, commit your changes before you merge." } else { "" }
            ),
            128,
        ));
    }
    Ok(())
}

/// A state a pull is not made in: what Git goes on in (a revert, a bisect, a mailbox) is refused by name, not guessed at.
fn refuse_state(repo: &Repository) -> Result<()> {
    match repo.state() {
        RepositoryState::Clean | RepositoryState::Bisect => Ok(()),
        state => Err(unsupported_error(
            OP,
            format!(
                "the repository is in the middle of another operation ({state:?}); nothing was changed beyond the fetch"
            ),
        )),
    }
}

fn line_of(old: Option<Oid>, new: Oid, name: &str) -> Vec<u8> {
    transaction_line(Format::of_id(new), old, Some(new), name)
}

fn announce(hooks: &mut HookSet, state: &str, line: &[u8], cancel: &Cancel, strength: Strength) -> Result<()> {
    crate::network_refs::announce_bytes(hooks, state, line, strength, cancel)
}

/// The calls that open a transaction (Git 2.56): `preparing` with the lines of `first`, then `prepared` with those of
/// `then`; one that refuses stops the pull, and that call's lines are told `aborted`. For HEAD's move `first` is the line
/// of HEAD and `then` that of the branch (Git announces `preparing` for HEAD and `prepared` for the branch only).
fn prepare(hooks: &mut HookSet, first: &[Vec<u8>], then: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    for (state, lines) in [("preparing", first), ("prepared", then)] {
        for line in lines {
            if let Err(error) = announce(hooks, state, line, cancel, Strength::Aborts) {
                for done in lines {
                    let _ = announce(hooks, "aborted", done, &Cancel::new(), Strength::Reports);
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

fn finish(hooks: &mut HookSet, state: &str, lines: &[Vec<u8>]) {
    for line in lines {
        let _ = announce(hooks, state, line, &Cancel::new(), Strength::Reports);
    }
}

/// Git prints "Updating <old>..<new>" before it refuses for local changes or untracked files in the way; the line goes in
/// front of that refusal (and of no other).
fn with_updating(repo: &Repository, m: &Move<'_>, error: anyhow::Error) -> anyhow::Error {
    let text = format!("{error:#}");
    if !text.starts_with("error: ") || !text.contains(" would be overwritten by merge:") {
        return error;
    }
    let short = |id: Oid| {
        repo.find_object(id, None)
            .and_then(|object| object.short_id())
            .ok()
            .and_then(|buffer| buffer.as_str().ok().map(str::to_string))
            .unwrap_or_else(|| id.to_string()[..7].to_string())
    };
    git_error(format!("Updating {}..{}\n{text}", short(m.head), short(m.target)), 1)
}

/// The proof of a move says of its refusals that nothing was changed. Here the fetch is done, and stays.
fn after_fetch(error: anyhow::Error) -> anyhow::Error {
    const NOTHING: &str = "nothing was changed";
    match error.downcast::<crate::Unsupported>() {
        Ok(refused) => unsupported_error(refused.operation, refused.requirement.replacen(NOTHING, STAYS, 1)),
        Err(other) => other,
    }
}

/// ORIG_HEAD, written as Git's merge writes it: announced to `reference-transaction` with no old value (also when the file
/// exists), then compare-and-set. A failure or a panic tells the hook `aborted` (a hook told `prepared` is always told how
/// it ended).
fn write_orig_head(repo: &Repository, hooks: &mut HookSet, who: &Ident, head: Oid, cancel: &Cancel) -> Result<()> {
    let before = repo.refname_to_id("ORIG_HEAD").ok();
    let line = line_of(None, head, "ORIG_HEAD");
    prepare(hooks, std::slice::from_ref(&line), std::slice::from_ref(&line), cancel)?;
    let wrote = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        native_write::failpoint("pull:orig-head")
            .map_err(|e| git_error(format!("fatal: cannot write ORIG_HEAD: {e}"), 128))
            .and_then(|()| {
                ref_store::update(repo, &Batch::new(OP, who, "updating ORIG_HEAD").set("ORIG_HEAD", head, before))
            })
    }));
    match wrote {
        Ok(Ok(())) => {
            finish(hooks, "committed", std::slice::from_ref(&line));
            Ok(())
        }
        Ok(Err(error)) => {
            finish(hooks, "aborted", std::slice::from_ref(&line));
            Err(error)
        }
        Err(panic) => {
            finish(hooks, "aborted", std::slice::from_ref(&line));
            std::panic::resume_unwind(panic)
        }
    }
}

/// A pull with nothing to bring: Git's merge still writes ORIG_HEAD (= HEAD) and announces it. A repository this engine
/// cannot write to is left as it was: the pull is "up to date" as before.
pub(crate) fn record_up_to_date(git: &Git, location: &RepositoryLocation, head: Oid, cancel: &Cancel) -> Result<()> {
    let Ok(repo) = native_write::open_for_write(git, location, OP) else { return Ok(()) };
    let who: Ident = identity::reflog_committer(git, &config_value::as_they_are(&repo)?, None)?;
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;
    write_orig_head(&repo, &mut hooks, &who, head, cancel)?;
    native_write::hooks::forget_auto_merge(repo.path(), native_write::format_of(&repo)?, &mut hooks, cancel)
}

/// Moves the branch, the index and the working folder. Returns the notices of files that could not be handled (named,
/// left as they were).
pub(crate) fn fast_forward(m: &Move<'_>, round: bring::Round<'_>) -> Result<Vec<String>> {
    let (git, location, cancel) = (m.git, m.location, m.cancel);
    let repo = native_write::open_for_write(git, location, OP)?;
    refuse_state(&repo)?;
    {
        let config = repo.config()?;
        // `branch.<name>.mergeoptions` is what Git's merge reads; `--ff-only` of the command line overrides only `--ff` and
        // `--no-ff`. Anything else (`--squash`, `--verify-signatures`, `--autostash`, ...) changes what the merge does
        let options_key = format!("branch.{}.mergeoptions", m.branch);
        guards::refuse_valueless(&config, OP, &[options_key.as_str()])?;
        if let Some(options) = config_value::text(&config, &options_key).unsupported(OP)?
            && let Some(other) = options.split_whitespace().find(|word| !matches!(*word, "--ff" | "--no-ff"))
        {
            return Err(unsupported_error(
                OP,
                format!(
                    "{options_key} is '{}', and Git's merge would act on {other}, which this engine does not do; nothing was \
                     changed beyond the fetch",
                    options.trim()
                ),
            ));
        }
        if config_value::flag(&config, "merge.verifysignatures").unsupported(OP)? == Some(true) {
            return Err(unsupported_error(
                OP,
                "merge.verifysignatures is on, so Git would verify the signature of the commit, which this engine does not do; \
                 nothing was changed beyond the fetch"
                    .to_string(),
            ));
        }
        if native_write::integrate::has_to_put_aside(&repo, m.head, OP)? {
            return Err(unsupported_error(
                OP,
                format!(
                    "merge.autostash is on, and there are changes in tracked files, which Git would put aside and bring back. \
                     Nothing was merged: {STAYS}. Commit or stash the changes, then pull again"
                ),
            ));
        }
    }
    let branch_ref = format!("refs/heads/{}", m.branch);
    let head_state = HeadState::read(&repo)?;
    if !matches!(&head_state, HeadState::Branch { name, target: Some(id) } if name == m.branch && *id == m.head) {
        return Err(moved("HEAD"));
    }
    let who: Ident = {
        let config = config_value::as_they_are(&repo)?;
        identity::reflog_committer(git, &config, None)?
    };
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;

    let changes: Vec<Change> = {
        let old_tree = repo.find_commit(m.head).and_then(|c| c.tree()).map_err(|e| native_write::fatal(&e))?;
        let new_tree = repo.find_commit(m.target).and_then(|c| c.tree()).map_err(|e| native_write::fatal(&e))?;
        checkout_guards::changes_for(&repo, Some(&old_tree), &new_tree, OP)?
    };
    let request = MoveRequest {
        git,
        location,
        operation: OP,
        wording: MERGE,
        changes: &changes,
        reading: crate::lfs::store::Reading::new(cancel),
    };
    // the proof, a first time before anything is announced or locked: a refusal here costs nothing
    let remote = crate::network_native::remote_of_branch(&repo.config()?, m.branch)?;
    let from = bring::From { commit: m.target, reference: Some(&branch_ref), remote: remote.as_deref(), stays: STAYS };
    // (not in a sparse checkout, as in a switch)
    let (first, seen) = match sparse_move::is_on(&repo, OP)? {
        true => (Ok(None), None),
        false => {
            let seen = SeenIndex::read(&repo, OP).map_err(after_fetch)?;
            (bring::prove(&request, &repo, seen.index(), &from, round).map(Some), Some(seen))
        }
    };
    if first.as_ref().is_err_and(bring::ends_with_a_list) {
        // (before anything is written or told to a hook: the pull begins again when the files are here)
        return Err(first.err().expect("an error"));
    }
    // Git writes ORIG_HEAD when it has decided to fast-forward, before it looks at the files: a refusal for local changes,
    // untracked files or a locked index leaves it behind, and so does this engine
    write_orig_head(&repo, &mut hooks, &who, m.head, cancel)?;
    let first = first.map_err(|error| after_fetch(with_updating(&repo, m, error)))?;
    cancel.check()?;

    let mut owner = SwitchOwner::claim(repo.path(), OP)?;
    let lock = HeadLock::take(&repo, OP)?;
    owner.locked_head(lock.lock_file())?;
    lock.verify_symref(&branch_ref)?;
    if repo.refname_to_id(&branch_ref).ok() != Some(m.head) {
        return Err(moved(&branch_ref));
    }
    // HEAD and the branch are one transaction: Git announces `preparing` for HEAD (its old value is the branch's) and
    // `prepared`, `committed` and `aborted` for the branch only
    let head_lines = vec![line_of(Some(m.head), m.target, "HEAD")];
    let update_lines = vec![line_of(Some(m.head), m.target, &branch_ref)];
    prepare(&mut hooks, &head_lines, &update_lines, cancel)?;
    let stop = |hooks: &mut HookSet, error: anyhow::Error| -> anyhow::Error {
        finish(hooks, "aborted", &update_lines);
        error
    };
    if let Err(error) = cancel.check() {
        return Err(stop(&mut hooks, error.into()));
    }

    // the move happens under the index lock, taken now, with the index read after it
    let mut txn = match IndexTxn::begin_seen(
        &native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write")),
        OP,
        seen,
    ) {
        Ok(txn) => txn,
        Err(error) => return Err(stop(&mut hooks, error)),
    };
    if let Err(error) = owner.locked_index(&repo.path().join("index.lock")) {
        return Err(stop(&mut hooks, error));
    }
    // (in a sparse checkout also what goes and comes with the patterns)
    let border = match Border::plan(&txn, &changes, &Conflicts::nothing_is_merged(), OP) {
        Ok(border) => border,
        Err(error) => return Err(stop(&mut hooks, after_fetch(with_updating(&repo, m, error)))),
    };
    let mut token = match first.filter(|first| border.is_none() && first.still_valid(&txn.index)) {
        Some(first) => first,
        None => match match &border {
            Some(border) => bring::prove_across(&request, &txn.repo, &txn.index, border, &from, round),
            None => worktree_guard::prove_move(&request, &txn.repo, &txn.index),
        } {
            Ok(token) => token,
            Err(error) => return Err(stop(&mut hooks, after_fetch(with_updating(&repo, m, error)))),
        },
    };
    let git_dir = repo.path().to_path_buf();
    let halfway = |cause: String| -> anyhow::Error {
        native_write::partial_error(
            OP,
            format!(
                "Some files already belong to the fetched commit, but the branch '{}' and the saved index were not \
                 changed. Cause: {cause}. Pull again: the files that were written are accepted when they hold what the \
                 commit says.",
                m.branch
            ),
        )
    };
    // Git's fast-forward refreshes the index first, while the files and the attributes are still
    // those of the old commit: see `native_write::refresh`.
    let replaced = touched(&changes, border.as_ref());
    if let Err(error) = native_write::refresh::refresh_index(&mut txn, git, OP, replaced) {
        let cause = crate::config_value::said(&error);
        return Err(stop(
            &mut hooks,
            git_error(
                format!("fatal: the index could not be compared with the files ({cause}); nothing was changed"),
                128,
            ),
        ));
    }
    if let Err(error) = round.last_look(cancel, &mut token) {
        return Err(stop(&mut hooks, error.into()));
    }
    let applied = match txn.move_files(token, None) {
        Ok(applied) => applied,
        Err(stopped) => {
            let error = if stopped.changed {
                halfway(stopped.cause)
            } else {
                stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128))
            };
            return Err(stop(&mut hooks, error));
        }
    };
    // the refresh left the paths of the move out; the write has just filled the entries of the files it made
    txn.mark_fresh(applied.written.iter().cloned());
    if let Some(border) = &border
        && let Err(error) = border.settle(&mut txn)
    {
        return Err(stop(&mut hooks, halfway(format!("the index could not be changed ({})", error.message()))));
    }
    match txn.commit_if_changed() {
        Ok(_) => {}
        Err(error) => {
            return Err(stop(
                &mut hooks,
                halfway(format!("the index could not be saved ({})", crate::config_value::said(&error))),
            ));
        }
    };
    worktree_writer::forget_record(&git_dir);
    // Git rewrites the index in every fast-forward (also to a commit with the same tree), and tells the hook
    let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new());

    // the branch, and HEAD's log with it; the files are the target's from here on
    let moved_to = |cause: String| -> anyhow::Error {
        native_write::partial_error(
            OP,
            format!(
                "The files and the index are now those of the fetched commit, but the branch '{}' was not moved. Cause: \
                 {cause}. Pull again to finish.",
                m.branch
            ),
        )
    };
    let message = format!("{}: Fast-forward", m.action);
    let moved_ok = native_write::failpoint("pull:branch")
        .map_err(|e| git_error(format!("fatal: cannot write the branch: {e}"), 128))
        .and_then(|()| lock.update(&repo, &Batch::new(OP, &who, &message).set(&branch_ref, m.target, Some(m.head))));
    if let Err(error) = moved_ok {
        return Err(stop(&mut hooks, moved_to(native_write::why(&error))));
    }
    drop(lock);
    finish(&mut hooks, "committed", &update_lines);
    let _ = hooks.run("post-merge", &["0".into()], None, &[], Strength::Reports, &Cancel::new());
    let mut notices = applied.notices;
    notices.extend(request.reading.notices());
    notices.extend(native_write::submodules_left::notes(&repo, &changes));
    notices.extend(native_write::integrate::clear_merge_files(&repo, &mut hooks, cancel)?);
    Ok(notices)
}
