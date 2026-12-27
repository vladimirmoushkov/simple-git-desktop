//! The files of a submodule, put at a commit: what `git checkout -q <commit>` does inside the submodule, which is what
//! `git submodule update` runs (and `update --remote`, `update --init`).
//!
//! Every file that is replaced, removed or created goes through lane C's guard and writer
//! (`native_write::worktree_guard`, `worktree_writer`), never through a libgit2 checkout; the index is written through an
//! `IndexTxn`, the owner file and the lock files are the switch's. What cannot be proven safe is refused by name before
//! any file, reference or log changes, in Git's words for a checkout.
//!
//! The submodule can have a sparse checkout of its own: its patterns decide then which files are there, as in a switch
//! (`native_write::sparse_move`); those of the repository around it have no part in this.
//!
//! Two cases share the proof and the writer:
//! - [`check_out_detached`]: a submodule that is populated moves from its HEAD to another commit and HEAD is detached
//!   there, with `reference-transaction`, `post-index-change` and `post-checkout`, as Git's checkout runs them;
//! - [`write_new_files`]: the folder of a new submodule is empty and its repository has no index yet (an initial
//!   checkout): the files of the commit HEAD already names are written, nothing else changes.

use crate::lfs::bring;
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::commit::transaction_line;
use crate::native_write::head::LogEntry;
use crate::native_write::hooks::{HookSet, Strength};
use crate::native_write::identity;
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::lock_owner::SwitchOwner;
use crate::native_write::refs::HeadState;
use crate::native_write::sparse_move::{self, Border, Conflicts, touched};
use crate::native_write::worktree_guard::{self, MoveRequest, Wording};
use crate::native_write::{self, head::HeadLock, worktree_writer};
use crate::object_id::{Format, zero_beside};
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git, model::RepositoryLocation};
use anyhow::Result;
use git2::{Oid, Repository, RepositoryState};
use std::path::{Path, PathBuf};

const OP: &str = "update submodules";
const GITLINK: u32 = 0o160000;
/// What is true when the large files of one submodule can't be had: others may be done.
const STAYS: &str = "this submodule was not changed";

/// `git checkout -q <commit>` words its refusals as a branch switch does.
const CHECKOUT: Wording = Wording { during: "the submodule was being updated", ..Wording::SWITCH };
pub(crate) const HOOKS: [&str; 3] = ["reference-transaction", "post-checkout", "post-index-change"];

/// What was written, for the undo of a call that fails later.
#[derive(Default)]
pub(crate) struct Written {
    /// The files, and the folders above them.
    pub made: worktree_writer::MadeList,
    /// The empty folders of the submodules inside the new one (a gitlink is a folder, never a file).
    pub folders: Vec<PathBuf>,
    /// The files are there and the index has them: a later failure (HEAD, a hook) takes nothing back.
    pub kept: bool,
}

impl Written {
    /// The submodules that `changes` creates in `workdir`.
    fn record(&mut self, workdir: &Path, changes: &[Change]) {
        let submodules = changes.iter().filter(|change| change.new.is_some_and(|(_, mode)| mode == GITLINK));
        self.folders.extend(submodules.map(|change| workdir.join(&change.path)));
    }
}

fn announce(hooks: &mut HookSet, state: &str, line: &[u8], cancel: &Cancel, strength: Strength) -> Result<()> {
    crate::network_refs::announce_bytes(hooks, state, line, strength, cancel)
}

/// A state in which Git's checkout would still go on but this engine does not look after (a rebase, a merge, a pick).
fn refuse_state(repo: &Repository) -> Result<()> {
    match repo.state() {
        RepositoryState::Clean | RepositoryState::Bisect => Ok(()),
        other => Err(unsupported_error(
            OP,
            format!(
                "the submodule is in the middle of another operation ({other:?}), which this engine does not look after"
            ),
        )),
    }
}

fn changes_between(repo: &Repository, from: Option<Oid>, to: Oid) -> Result<Vec<Change>> {
    let tree_of = |id: Oid| repo.find_commit(id).and_then(|c| c.tree()).map_err(|e| native_write::fatal(&e));
    let old = from.map(tree_of).transpose()?;
    let new = tree_of(to)?;
    checkout_guards::changes_for(repo, old.as_ref(), &new, OP)
}

fn with_those_of_the_download(mut notices: Vec<String>, request: &MoveRequest<'_>) -> Vec<String> {
    notices.extend(request.reading.of_the_download());
    notices
}

/// The proof that counts, under the index lock: `first` when the index is what it saw, and in a sparse checkout the only one,
/// since which files go and come is known from this index alone. It may end with a list of large files to download.
fn proved(
    request: &MoveRequest<'_>,
    txn: &IndexTxn,
    first: Option<worktree_writer::Token>,
    from: &bring::From<'_>,
    round: bring::Round<'_>,
) -> Result<(worktree_writer::Token, Option<Border>)> {
    let border = Border::plan(txn, request.changes, &Conflicts::nothing_is_merged(), OP)?;
    let token = match (&border, first.filter(|first| first.still_valid(&txn.index))) {
        (Some(border), _) => bring::prove_across(request, &txn.repo, &txn.index, border, from, round)?,
        (None, Some(first)) => first,
        (None, None) => worktree_guard::prove_move(request, &txn.repo, &txn.index)?,
    };
    let outside = border.as_ref().map(Border::outside).unwrap_or_default();
    Ok((token.with_outside(outside), border))
}

/// The files of the commit HEAD names, into the working folder of `location` that is empty, whose repository has no
/// index: Git's initial checkout. `written` receives what the move creates (nothing when the proof refuses it), so that
/// the caller can take it back if a later step fails.
pub(crate) fn write_new_files(
    git: &Git,
    location: &RepositoryLocation,
    commit: Oid,
    written: &mut Written,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    let workdir = location.worktree_path.clone().expect("checked by open_for_write");
    let changes = changes_between(&repo, None, commit)?;
    let request = MoveRequest {
        git,
        location,
        operation: OP,
        wording: CHECKOUT,
        changes: &changes,
        reading: crate::lfs::store::Reading::new(cancel),
    };
    let wanted_by = bring::From { commit, reference: None, remote: None, stays: STAYS };
    let first = match sparse_move::is_on(&repo, OP)? {
        true => None,
        false => {
            let index = repo.index().map_err(|e| native_write::fatal(&e))?;
            Some(bring::prove(&request, &repo, &index, &wanted_by, round)?)
        }
    };
    cancel.check()?;
    let mut txn = IndexTxn::begin(&native_write::resolved_folder(&workdir), OP)?;
    let (token, border) = proved(&request, &txn, first, &wanted_by, round)?;
    // Recorded only now, after the proof: a path the proof refused (a file another program made in the folder while the clone
    // ran) was never this call's, and the take-back must not remove it. Before the proof the plan was recorded, and a refusal
    // took back files the engine had not written (G3 H2).
    written.record(&workdir, border.as_ref().map_or(&changes[..], Border::changes));
    let git_dir = repo.path().to_path_buf();
    let applied = txn.move_files_recording(token, &written.made).map_err(|stopped| {
        if stopped.changed {
            native_write::partial_error(
                OP,
                format!(
                    "Some files of the new submodule were written, but not all. Cause: {}. They are taken back.",
                    stopped.cause
                ),
            )
        } else {
            stopped.unchanged(git_error(format!("fatal: {}; no file was changed", stopped.cause), 128))
        }
    })?;
    let not_saved = |error: git2::Error| {
        native_write::partial_error(
            OP,
            format!(
                "The files of the new submodule were written, but its index could not be saved ({}).",
                error.message()
            ),
        )
    };
    border.iter().try_for_each(|border| border.settle(&mut txn)).map_err(not_saved)?;
    txn.commit_if_changed().map_err(not_saved)?;
    worktree_writer::forget_record(&git_dir);
    Ok(with_those_of_the_download(applied.notices, &request))
}

/// `git checkout -q <target>` in the populated submodule at `location`: the files, the index and HEAD (detached) move from
/// HEAD to `target`. Returns the notices of files that could not be handled (named, left as they were).
///
/// With `emptied`, it is `git checkout -q -f <target>` in a folder that was emptied and connected again to the repository
/// it had (`git submodule deinit` keeps that, with its index, in which the caller found nothing staged): every file is
/// written, also when HEAD is at `target` already. `emptied` receives what the move creates, as in [`write_new_files`].
pub(crate) fn check_out_detached(
    git: &Git,
    location: &RepositoryLocation,
    target: Oid,
    mut emptied: Option<&mut Written>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let repo = native_write::open_for_write(git, location, OP)?;
    refuse_state(&repo)?;
    native_write::interrupted_merge::before_write(&repo, OP)?;
    native_write::stopped_switch::before_write(git, &repo, cancel)?;
    let head = HeadState::read(&repo)?;
    let from = head.commit();
    if from == Some(target) && emptied.is_none() {
        return Ok(Vec::new());
    }
    let who = {
        let config = crate::config_value::as_they_are(&repo)?;
        identity::reflog_committer(git, &config, None)?
    };
    let mut hooks = HookSet::locate(git, &repo, OP)?;
    hooks.ensure_runnable(OP, &HOOKS)?;
    let changes = changes_between(&repo, from.filter(|_| emptied.is_none()), target)?;
    let request = MoveRequest {
        git,
        location,
        operation: OP,
        wording: CHECKOUT,
        changes: &changes,
        reading: crate::lfs::store::Reading::new(cancel),
    };
    let wanted_by = bring::From { commit: target, reference: None, remote: None, stays: STAYS };
    let first = match sparse_move::is_on(&repo, OP)? {
        true => None,
        false => {
            let index = match emptied {
                // (its entries would say that the files are there)
                Some(_) => native_write::format_of(&repo)?.new_index(),
                None => repo.index(),
            };
            Some(bring::prove(&request, &repo, &index.map_err(|e| native_write::fatal(&e))?, &wanted_by, round)?)
        }
    };
    cancel.check()?;

    let mut owner = SwitchOwner::claim(repo.path(), OP)?;
    let lock = HeadLock::take(&repo, OP)?;
    owner.locked_head(lock.lock_file())?;
    lock.verify(&head)?;
    // Git's checkout updates HEAD without naming its old value, so the hooks read zeros there, detached or not (the
    // reflog line has the real one)
    let line = transaction_line(Format::of_id(target), None, Some(target), "HEAD");
    // Git 2.56 opens every transaction with `preparing`
    for state in ["preparing", "prepared"] {
        if let Err(error) = announce(&mut hooks, state, &line, cancel, Strength::Aborts) {
            let _ = announce(&mut hooks, "aborted", &line, &Cancel::new(), Strength::Reports);
            return Err(error);
        }
    }
    let stop = |hooks: &mut HookSet, error: anyhow::Error| -> anyhow::Error {
        let _ = announce(hooks, "aborted", &line, &Cancel::new(), Strength::Reports);
        error
    };
    if let Err(error) = cancel.check() {
        return Err(stop(&mut hooks, error.into()));
    }
    // A hook that was told `prepared` is always told how it ended: a panic until HEAD is moved is `aborted` too.
    let moved_on = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Vec<String>> {
        let mut txn = match IndexTxn::begin(
            &native_write::resolved_folder(location.worktree_path.as_deref().expect("checked by open_for_write")),
            OP,
        ) {
            Ok(txn) => txn,
            Err(error) => return Err(stop(&mut hooks, error)),
        };
        if let Err(error) = owner.locked_index(&repo.path().join("index.lock")) {
            return Err(stop(&mut hooks, error));
        }
        if emptied.is_some()
            && let Err(error) = txn.index.clear()
        {
            return Err(stop(&mut hooks, native_write::fatal(&error)));
        }
        let (token, border) = match proved(&request, &txn, first, &wanted_by, round) {
            Ok(proved) => proved,
            Err(error) => return Err(stop(&mut hooks, error)),
        };
        let git_dir = repo.path().to_path_buf();
        let old_label = head.reflog_name();
        let taken_back = emptied.is_some();
        let halfway = |cause: String| -> anyhow::Error {
            if taken_back {
                let text = format!(
                    "The files of {target} could not be written; those that were are taken back. Cause: {cause}"
                );
                return native_write::partial_error(OP, text);
            }
            native_write::partial_error(
                OP,
                format!(
                    "Some files already belong to {target}, but the submodule's HEAD ('{old_label}') and its saved index \
                 were not changed. Cause: {cause}. Update again: the files that were written are accepted when they \
                 hold what the commit says."
                ),
            )
        };
        if let Some(written) = emptied.as_deref_mut() {
            written.record(
                location.worktree_path.as_deref().expect("checked by open_for_write"),
                border.as_ref().map_or(&changes[..], Border::changes),
            );
        }
        // Git's checkout refreshes the index first, while the files and the attributes are still those of the old commit:
        // see `native_write::refresh`.
        let replaced = touched(&changes, border.as_ref());
        if let Err(error) = native_write::refresh::refresh_index(&mut txn, git, OP, replaced) {
            let cause = error.message();
            let text = format!("fatal: the index could not be compared with the files ({cause}); nothing was changed");
            return Err(stop(&mut hooks, git_error(text, 128)));
        }
        let applied = match &emptied {
            Some(written) => txn.move_files_recording(token, &written.made),
            None => txn.move_files(token, None),
        };
        let applied = match applied {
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
        let settled = border.iter().try_for_each(|border| border.settle(&mut txn));
        if let Err(error) = settled.and_then(|()| txn.commit_if_changed()) {
            return Err(stop(&mut hooks, halfway(format!("the index could not be saved ({})", error.message()))));
        }
        if let Some(written) = emptied {
            written.kept = true;
        }
        worktree_writer::forget_record(&git_dir);
        // Git writes its index for every checkout, a move to a commit with the same tree too, and says so to the hook
        let _ = hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, &Cancel::new());
        // (Git logs no move of a detached HEAD to where it is)
        let already = from == Some(target) && old_label == target.to_string();
        let message = format!("checkout: moving from {old_label} to {target}");
        let entry = LogEntry { old: from.unwrap_or(zero_beside(target)), new: target, who: &who, message: &message };
        let moved = native_write::failpoint("submodule:head")
            .map_err(|e| git_error(format!("fatal: cannot write HEAD: {e}"), 128))
            .and_then(|()| lock.write_detached(target, (!already).then_some(entry)));
        if let Err(error) = moved {
            return Err(stop(
                &mut hooks,
                native_write::partial_error(
                    OP,
                    format!(
                        "The files and the index of the submodule are now those of {target}, but its HEAD still names \
                     '{old_label}'. Cause: {error}. Update again to finish."
                    ),
                ),
            ));
        }
        Ok(with_those_of_the_download(applied.notices, &request))
    }));
    let notices = match moved_on {
        Ok(result) => result?,
        Err(payload) => {
            let _ = announce(&mut hooks, "aborted", &line, &Cancel::new(), Strength::Reports);
            std::panic::resume_unwind(payload);
        }
    };
    let _ = announce(&mut hooks, "committed", &line, &Cancel::new(), Strength::Reports);
    let hook = hooks.run(
        "post-checkout",
        &[from.unwrap_or(zero_beside(target)).to_string(), target.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    // The submodule is moved by now. A `post-checkout` that fails makes Git's checkout exit 1 with the hook's output
    // (and `submodule update` adds its own "Unable to checkout" line, see `bring_to`).
    if let Ok(Some(run)) = hook
        && run.code != 0
    {
        return Err(git_error(run.output.trim_end().to_string(), 1));
    }
    Ok(notices)
}
