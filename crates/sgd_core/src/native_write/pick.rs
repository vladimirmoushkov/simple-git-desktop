//! `git cherry-pick` without a Git program: the start (one commit or several, `-x`, `-m`, `--no-commit`), `--continue`,
//! `--skip` and `--abort`, leaving the repository as the command leaves it.
//!
//! Each commit is merged in memory with its parent as the base ([`compute_with_base`], what it cannot answer exactly
//! like Git is refused by name before anything is written); the working folder and the index change through the one
//! writer ([`land`]), so local changes in the way are refused in Git's words and a file saved during the move is kept.
//! A clean pick is committed with the picked commit's author, its message (with the `(cherry picked from commit ...)`
//! line for `-x`) and the reflog line `cherry-pick: <subject>`; a pick that conflicts stops with `CHERRY_PICK_HEAD`,
//! `MERGE_MSG` (the message and the `# Conflicts:` block), `AUTO_MERGE` and, for several commits, the `sequencer/` folder.
//!
//! **Continue** commits the stopped pick through the engine's commit (the author of the picked commit, `MERGE_MSG`, the
//! reflog line `commit (cherry-pick): <subject>`, every hook `git commit` runs), then picks the rest. **Skip** and
//! **abort** are `git reset --merge`: the files of the stopped pick go back to what HEAD has (a conflicted file whatever
//! its content, a staged file only when the working file is still what the index has), unstaged work stays.
//!
//! What is not reproduced is refused by name before anything is written: a root commit, a detached HEAD or an unborn
//! branch, several commits with `--no-commit`, a conflict with `--no-commit`, a merge commit among several, staged
//! changes with `--no-commit`, a `reference-transaction` hook, and the abort of a sequence after HEAD was moved.

use super::abort::{ABORT_PICK, GoBack, LOSE_PICK, SKIP_PICK, go_back, with_advice};
use super::commit::{Cleanup, cleaned, git_path};
use super::config_text::with_notices;
use super::cut_off;
use super::guards;
use super::head::LogEntry;
use super::hooks::{HookFailed, HookSet, RefTransaction, Strength, end_auto_merge, end_pseudo, hook_failed};
use super::identity::{self, Ident, Role};
use super::index_txn::SeenIndex;
use super::integrate::{
    MERGE_WORDING, NothingStaged, Question, land, move_branch, said_with, says_all, staged_changes_in_the_way,
    staged_in, staged_paths, worked_tree, write_state_file,
};
use super::merge_compute::{MergedEntry, compute_with_base};
use super::merge_state::{self, Labels};
use super::refs::{HeadState, subject};
use super::signing::{self, ChangedMeanwhile, NewCommit, NotSigned, Signer, Waiting};
use super::sparse_move::{self, Conflicts};
use super::stand::Held;
use crate::cherry_pick::{AsSeen, is_other_pick};
use crate::config_value::Choose as _;
use crate::errors::{git_error, unsupported_error};
use crate::lfs::bring;
use crate::lfs::fetch::Missing;
use crate::model::{CherryPickOptions, CherryPickResult, CherryPickStop, LostWithPick, RepositoryLocation};
use crate::object_id::Format;
use crate::parse::is_object_id;
use crate::progress::Progress;
use crate::ref_store::{Pseudo, pseudo_bytes, pseudo_is_set, set_pseudo};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::Path;
use std::rc::Rc;

const OP: &str = "cherry-pick";

/// What happened to one commit.
enum Step {
    Committed,
    /// `--no-commit`: the changes are staged, nothing is committed.
    Applied,
    Stopped {
        kind: CherryPickStop,
        paths: Vec<String>,
        message: String,
    },
}

/// What a run of picks came to.
enum Outcome {
    Done,
    Stopped { kind: CherryPickStop, paths: Vec<String>, message: String },
}

/// What a cherry-pick runs. (Its commit after a conflict is [`super::commit`]'s, which asks
/// for its own hooks.)
const HOOKS: [&str; 4] = ["prepare-commit-msg", "post-commit", "post-index-change", "reference-transaction"];

struct Run<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    repo: Rc<Repository>,
    hooks: HookSet,
    branch: String,
    head: Oid,
    who: Ident,
    record_origin: bool,
    mainline: Option<u32>,
    no_commit: bool,
    /// `commit.gpgSign` is on, but nothing is committed: Git notes it among the options all the same.
    would_sign: bool,
    /// Continue or Skip: the sequence is there already.
    continued: bool,
    comment: u8,
    /// As they were before the first pick: who commits and how a message is cleaned Git asks once, and what a hook changes
    /// counts for the next cherry-pick (tests/native_pick_settings.rs).
    settings: git2::Config,
    /// `commit.cleanup` of them.
    cleanup: Option<String>,
    advice: bool,
    created: Vec<Oid>,
    /// The files that could not be handled and were left as they are (Git prints a warning for each).
    notices: Vec<String>,
    progress: Option<&'a dyn Fn(Progress)>,
    cancel: &'a Cancel,
    round: bring::Round<'a>,
    /// The index as the pick before left it. It lives as long as this call: a Continue reads the file.
    kept: Option<SeenIndex>,
    /// Whether the pick at hand comes before any change, so that everything can begin again after a download.
    is_first: bool,
    /// The first pick of this run was refused before, when it had not begun.
    retries: bool,
    /// How the picks are signed (`commit.gpgSign`, or the `gpg-sign` the cherry-pick was started with).
    signer: Option<Signer>,
    /// The start of the sequence and what is still to pick, the commit in hand first (several commits only).
    rest: Option<(Oid, Vec<Oid>)>,
    /// What the person looked at who gives the pick up: only that is thrown away.
    seen: Option<&'a AsSeen<'a>>,
}

/// What became of the first pick of a list that is not in progress.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    /// It is committed.
    Done,
    /// It had not begun, or that can't be told.
    Refused,
    /// The person took its conflict back.
    PutAside,
}

impl<'a> Run<'a> {
    fn open(
        git: &'a Git,
        location: &'a RepositoryLocation,
        options: &CherryPickOptions,
        progress: Option<&'a dyn Fn(Progress)>,
        cancel: &'a Cancel,
        round: bring::Round<'a>,
    ) -> Result<Run<'a>> {
        let repo = super::open_for_write(git, location, OP)?;
        super::interrupted_merge::before_write(&repo, OP)?;
        // (each reason says that nothing was changed: this comes before the first write)
        let (branch, head) = match HeadState::read_to_write(&repo)? {
            HeadState::Branch { name, target: Some(tip) } => (name, tip),
            _ => {
                return Err(unsupported_error(
                    OP.to_string(),
                    "it needs a branch that is checked out and has a commit; nothing was changed".to_string(),
                ));
            }
        };
        merge_state::refuse_pick_settings(&repo, OP)?;
        // (one state of the settings, for all picks of this run)
        let config = crate::config_value::as_they_are(&repo)?;
        guards::refuse_valueless(&config, OP, &["commit.cleanup", "advice.mergeconflict"])?;
        let cleanup = crate::config_value::bytes(&config, "commit.cleanup").unsupported(OP)?;
        let advice = config.get_bool("advice.mergeConflict").unwrap_or(true);
        let who = identity::reflog_committer(git, &config, None)?;
        let mut hooks = HookSet::locate(git, &repo, OP)?;
        hooks.ensure_runnable(OP, &HOOKS)?;
        // a pick that will commit needs a committer date this engine reads: found out now, not after the files are written
        if !options.no_commit {
            identity::refuse_unreadable_date(git, super::identity::Role::Committer)?;
        }
        let comment = merge_state::comment_character(&repo);
        Ok(Run {
            git,
            location,
            repo,
            hooks,
            branch,
            head,
            who,
            record_origin: options.record_origin,
            mainline: options.mainline,
            no_commit: options.no_commit,
            would_sign: false,
            continued: false,
            comment,
            settings: config,
            // (a value that is not text is a word that is none)
            cleanup: cleanup.and_then(|word| String::from_utf8(word).ok()),
            advice,
            created: Vec::new(),
            notices: Vec::new(),
            progress,
            cancel,
            round,
            is_first: false,
            kept: None,
            retries: false,
            signer: None,
            rest: None,
            seen: None,
        })
    }

    /// Finds the settings and the program of the signature: before the first write, like everything that can refuse.
    fn with_signer(mut self, asked: Option<&str>) -> Result<Run<'a>> {
        self.signer = Signer::for_picks(self.git, &self.repo, &self.settings, asked, OP)?;
        Ok(self)
    }

    /// What became of `item`, the first of the list, where no pick head says that it is in progress. `.git/sequencer` can't
    /// tell a pick that was refused before it began from a conflict that was put aside with a reset; `AUTO_MERGE` and
    /// HEAD's log mostly can. In doubt it counts as refused: a pick too many shows its conflict once more, or that nothing
    /// is left of it, and Skip leaves it out; one too few would be lost. Tests: `native_pick_continue`.
    fn left_at(&self, item: Oid, original: Option<Oid>) -> Left {
        if self.is_picked_since(item, original) {
            return Left::Done;
        }
        let git_dir = self.repo.path();
        let stop = std::fs::read(git_dir.join("sequencer/abort-safety"));
        let stop = stop.ok().and_then(|bytes| abort_safety_in(&bytes, Format::of_id(self.head)));
        // every reset and every commit takes it away
        if stop == Some(self.head) && git_dir.join("AUTO_MERGE").is_file() {
            return Left::Refused;
        }
        let Ok(log) = self.repo.reflog("HEAD") else { return Left::Refused };
        let written = std::fs::metadata(git_dir.join("sequencer/todo")).and_then(|meta| meta.modified()).ok();
        let written =
            written.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map(|at| at.as_secs() as i64);
        for entry in log.iter() {
            let moved = entry.id_old() != entry.id_new();
            if moved && Some(entry.id_new()) == stop {
                break;
            }
            // A reset may be older than the stop: from before the list, or for the conflict before this one. (Whole seconds.)
            if !moved && written.is_none_or(|at| entry.committer().when().seconds() <= at) {
                break;
            }
            let said = entry.message_bytes().unwrap_or_default();
            if said.starts_with(b"reset:") {
                return Left::PutAside;
            }
            if said.starts_with(b"commit (cherry-pick):") {
                return Left::Done;
            }
        }
        Left::Refused
    }

    /// Whether a commit since the list began is a pick of `item`: it says so (`-x`), or it is the same change by the same
    /// author at the same time.
    fn is_picked_since(&self, item: Oid, original: Option<Oid>) -> bool {
        let change = |commit: &git2::Commit<'_>| {
            let old = commit.parent(0).and_then(|parent| parent.tree()).ok()?;
            self.repo.diff_tree_to_tree(Some(&old), commit.tree().ok().as_ref(), None).ok()?.patchid(None).ok()
        };
        let picked = || {
            let commit = self.repo.find_commit(item).ok()?;
            let from = format!("(cherry picked from commit {item})");
            let mut walk = self.repo.revwalk().ok()?;
            walk.simplify_first_parent().ok()?;
            walk.push(self.head).ok()?;
            walk.hide(original?).ok()?;
            Some(walk.filter_map(Result::ok).filter_map(|id| self.repo.find_commit(id).ok()).any(|made| {
                let (one, other) = (made.author(), commit.author());
                made.message_bytes().trim_ascii_end().ends_with(from.as_bytes())
                    || one.email_bytes() == other.email_bytes()
                        && one.when() == other.when()
                        && change(&made).is_some_and(|made| change(&commit) == Some(made))
            }))
        };
        picked().unwrap_or(false)
    }

    /// Finds the large files that `picks`, made one after the other on `start`, will write and that are not here, before
    /// anything is changed: after the first of them is committed, the operation can't begin again. That is the only thing it
    /// ever ends with; about everything else it is silent, and the pick decides when its turn comes. `stays`: what is true
    /// when the files can't be had.
    fn large_files_ahead(&self, start: Result<Oid>, picks: &[Oid], stays: &'static str) -> Result<()> {
        let (Ok(start), Some(last)) = (start, picks.last()) else { return Ok(()) };
        let reading = crate::lfs::store::Reading::new(self.cancel);
        let from = bring::From { commit: *last, reference: None, remote: bring::Remote::AsSet, stays };
        bring::listed(&reading, &from, self.round, || {
            // The commits' own changes are looked at first: only where they lack something are the picks worked out.
            if !reading.can_ask()
                || !crate::lfs::rules_ahead::may_apply_to_picks(self.git, &self.repo, start, &self.runs_of(picks))
                || !picks.iter().any(|id| self.may_lack_contents(*id))
            {
                return Ok(());
            }
            let mut missing: Vec<Missing> = Vec::new();
            let mut ours = start;
            for id in picks {
                self.cancel.check()?;
                let Some((tree, conflicts, goes_on)) = self.worked_out(ours, *id) else { break };
                for mut file in self.missing_between(ours, tree, &conflicts, &reading) {
                    if !missing.iter().any(|other| other.pointer.oid == file.pointer.oid) {
                        file.path = format!("{} of commit {}", file.path, short_id(&self.repo, *id));
                        missing.push(file);
                    }
                }
                if !goes_on {
                    break;
                }
                ours = tree;
            }
            self.cancel.check()?;
            if missing.is_empty() {
                return Ok(());
            }
            Err(super::worktree_lfs::not_here(OP, missing, &std::collections::BTreeSet::new(), &reading))
        })
    }

    /// `picks` in pieces that follow each other in one history: the commit before each piece, and its last one. (A commit
    /// that can't be picked is in none: the list ends there.)
    fn runs_of(&self, picks: &[Oid]) -> Vec<(Oid, Oid)> {
        let mut runs: Vec<(Oid, Oid)> = Vec::new();
        for id in picks {
            let Some(before) = self.repo.find_commit(*id).ok().and_then(|commit| self.parent_ahead(&commit)) else {
                break;
            };
            match runs.last_mut() {
                Some((_, last)) if *last == before => *last = *id,
                _ => runs.push((before, *id)),
            }
        }
        runs
    }

    fn may_lack_contents(&self, picked: Oid) -> bool {
        let changes = || {
            let commit = self.repo.find_commit(picked).ok()?;
            let old = self.repo.find_commit(self.parent_ahead(&commit)?).ok()?.tree().ok()?;
            super::checkout_guards::changes(&self.repo, Some(&old), &commit.tree().ok()?).ok()
        };
        changes().is_some_and(|changes| super::worktree_lfs::may_lack_contents(&self.repo, &changes))
    }

    fn missing_between(
        &self,
        old: Oid,
        new: Oid,
        conflicts: &[Vec<u8>],
        reading: &crate::lfs::store::Reading,
    ) -> Vec<Missing> {
        let (Ok(old), Ok(new)) = (self.repo.find_tree(old), self.repo.find_tree(new)) else { return Vec::new() };
        let Ok(changes) = super::checkout_guards::changes(&self.repo, Some(&old), &new) else { return Vec::new() };
        // (in a sparse checkout only what comes to the disk)
        let conflicts = Conflicts::at(conflicts.iter().map(Vec::as_slice));
        let Ok(changes) = sparse_move::changes_ahead(&self.repo, changes, &conflicts, OP) else { return Vec::new() };
        super::worktree_lfs::missing_ahead(self.git, &self.repo, &new, OP, &changes, reading)
    }

    /// The commit that `commit` is compared with. None where [`Run::pick_step`] refuses.
    fn parent_ahead(&self, commit: &git2::Commit<'_>) -> Option<Oid> {
        match (commit.parent_count(), self.mainline) {
            (1, None) => commit.parent_id(0).ok(),
            (2.., Some(number)) => commit.parent_id((number as usize).checked_sub(1)?).ok(),
            _ => None,
        }
    }

    /// The tree that picking `picked` onto the tree `ours` leaves in the files, the paths in conflict, and whether the next pick follows then: not
    /// after a conflict, or when nothing is left of the commit. None when it can't be told.
    fn worked_out(&self, ours: Oid, picked: Oid) -> Option<(Oid, Vec<Vec<u8>>, bool)> {
        let commit = self.repo.find_commit(picked).ok()?;
        // (nothing names these objects yet: the pick itself, which finds them there, flushes them)
        let _batch = super::flush::batch(&self.repo);
        let computed = compute_with_base(&self.repo, self.parent_ahead(&commit)?, ours, picked).ok()?.ok()?;
        let (labels, style) = (Labels::for_pick(&commit, 7), merge_state::conflict_style(&self.repo));
        let worked = worked_tree(&self.repo, &computed, &labels, style, OP).ok()?;
        let conflicts = worked.stages.iter().map(|entry| entry.path.to_vec()).collect();
        let tree = worked.tree;
        Some((tree, conflicts, computed.is_clean() && (self.no_commit || tree != ours)))
    }

    fn options_to_write(&self) -> Option<Written> {
        let (record_origin, signed) = (self.record_origin, self.signer.is_some() || self.would_sign);
        (!self.continued).then_some(Written { no_commit: self.no_commit, record_origin, signed })
    }

    fn head_tree(&self) -> Result<Oid> {
        Ok(self.repo.find_commit(self.head).map_err(|e| super::fatal(&e))?.tree_id())
    }

    /// The tree a pick is merged into: HEAD's, or the index's when nothing is committed, with what is staged there already.
    fn our_tree(&self) -> Result<Oid> {
        if !self.no_commit {
            return self.head_tree();
        }
        self.staged_tree()
    }

    fn staged_tree(&self) -> Result<Oid> {
        let mut index = self.repo.read_index().map_err(|e| super::fatal(&e))?;
        if index.has_conflicts() {
            return Err(git_error("error: your index file is unmerged.\nfatal: cherry-pick failed", 128));
        }
        super::commit::tree_without_intent_to_add(&self.repo, &mut index)
    }

    /// Whether anything is staged apart from the files in conflict.
    fn staged_beside_conflicts(&self) -> Result<bool> {
        let index = self.repo.read_index().map_err(|e| super::fatal(&e))?;
        let staged = staged_in(&self.repo, &index, self.head_tree()?)?;
        let mut open = std::collections::BTreeSet::new();
        for conflict in index.conflicts().map_err(|e| super::fatal(&e))? {
            let conflict = conflict.map_err(|e| super::fatal(&e))?;
            if let Some(entry) = conflict.our.or(conflict.their).or(conflict.ancestor) {
                open.insert(String::from_utf8_lossy(&entry.path).into_owned());
            }
        }
        Ok(staged.iter().any(|path| !open.contains(path)))
    }

    /// [`recorded_too_late`] for a pick that commits nothing: no pick head says where it stands, and what is staged is not of
    /// this commit alone. Of several, the list is written here (Git leaves it too), so that Abort is there and the rest is
    /// not forgotten.
    fn staged_too_late(&self, error: &anyhow::Error) -> anyhow::Error {
        const STAGED: &str = "The picked changes are in the files and staged";
        let state = match &self.rest {
            None => format!(
                "{STAGED}, together with everything that was staged before, but the message for their commit is not \
                 prepared. Look at them, resolve what is in conflict and commit them; to discard them would take the \
                 earlier staged changes too"
            ),
            Some((start, rest)) => {
                match write_sequencer(&self.repo, *start, rest, self.options_to_write(), self.head) {
                    Ok(()) => format!(
                        "{STAGED}, with those of the commits before, and the cherry-pick is in progress, but the message \
                         for their commit is not prepared. Commit them to go on with the rest, or Abort goes back to \
                         where the picking began"
                    ),
                    Err(_) => {
                        use super::state_files::{Withdrawn, withdraw_sequence};
                        let git_dir = self.repo.path();
                        // (the list of a cherry-pick that is gone on with was there before, and is out of date now)
                        let left = match self.continued {
                            true if git_dir.join("sequencer").join("todo").exists() => Withdrawn::Shows,
                            true => Withdrawn::Whole,
                            false => withdraw_sequence(git_dir),
                        };
                        let then = match rest.len() {
                            0 | 1 => String::new(),
                            more => format!(", then pick the rest ({})", more - 1),
                        };
                        match left {
                            // (the order matters: before the commit an Abort may take the staged changes back)
                            Withdrawn::Shows => format!(
                                "{STAGED}, with those of the commits before. Commit them first. The app still shows a \
                                 cherry-pick after that: choose Abort then, it only clears the display{then}"
                            ),
                            Withdrawn::Whole => format!(
                                "{STAGED}, with those of the commits before, but they do not show as a cherry-pick. \
                                 Commit them{then}"
                            ),
                            Withdrawn::Folder => format!(
                                "{STAGED}, with those of the commits before, but they do not show as a cherry-pick. \
                                 Commit them and delete the folder {}, which could not be removed{then}",
                                super::state_files::sequencer_folder(git_dir)
                            ),
                        }
                    }
                }
            }
        };
        super::partial_error(OP, format!("{state}. Cause: {}.", super::why(error)))
    }

    /// Picks one commit onto HEAD, or into the index and the files alone.
    fn pick_step(&mut self, picked: Oid) -> Result<Step> {
        self.cancel.check()?;
        let commit = self.repo.find_commit(picked).map_err(|e| super::fatal(&e))?;
        let failed = |text: String| git_error(format!("{text}\nfatal: cherry-pick failed"), 128);
        let parent = match (commit.parent_count(), self.mainline) {
            (0, _) => {
                cut_off::refuse_at_a_cut(&commit, OP)?;
                return Err(unsupported_error(
                    OP.to_string(),
                    format!(
                        "{picked} is the first commit of its history, so there is no commit before it to compare it with; \
                         nothing was changed"
                    ),
                ));
            }
            (1, None) => commit.parent_id(0).map_err(|e| super::fatal(&e))?,
            (1, Some(_)) => {
                return Err(failed(format!("error: mainline was specified but commit {picked} is not a merge.")));
            }
            (_, None) => return Err(failed(format!("error: commit {picked} is a merge but no -m option was given."))),
            (count, Some(number)) if number as usize > count => {
                return Err(failed(format!("error: commit {picked} does not have parent {number}")));
            }
            (_, Some(number)) => commit.parent_id(number as usize - 1).map_err(|e| super::fatal(&e))?,
        };
        let original = super::commit::picked_message(&commit, OP)?;
        let head_tree = self.our_tree()?;
        // (one reading of the index for this question and for the proof of the move)
        let nothing_staged = match self.no_commit {
            true => None,
            false => match NothingStaged::read(&self.repo, head_tree, OP, self.kept.take())? {
                Ok(nothing) => Some(nothing),
                Err(_) => return Err(pick_failed(staged_changes_in_the_way())),
            },
        };
        let _keeping = super::kept_trees::keep(&self.repo);
        // (what the merge makes is on the disk before the index or a state file names it)
        let batch = super::flush::batch(&self.repo);
        let computed =
            match compute_with_base(&self.repo, parent, if self.no_commit { head_tree } else { self.head }, picked)? {
                Ok(computed) => computed,
                Err(refusal) => return Err(refusal.into_error(OP)),
            };
        let rerere = if computed.is_clean() { None } else { Some(merge_state::conflict_settings(&self.repo, OP)?) };
        let short = short_id(&self.repo, picked);
        let labels = Labels::for_pick(&commit, 7);
        let style = merge_state::conflict_style(&self.repo);
        let worked = worked_tree(&self.repo, &computed, &labels, style, OP)?;
        batch.finish()?;
        // what the commit will need and may be refused for: asked before the files are written
        let author = if computed.is_clean() && !self.no_commit && worked.tree != head_tree {
            Some(super::commit::picked_author(&commit, OP)?)
        } else {
            None
        };
        let stages: Vec<&MergedEntry> = worked.stages.iter().collect();
        let message =
            merge_state::cherry_pick_message(&original, &picked.to_string(), self.record_origin, self.comment);
        // what records a stop, asked for before a file is written
        let needed: &[&str] = match (self.no_commit, computed.is_clean() && worked.tree != head_tree) {
            (true, true) => &["MERGE_MSG"],
            (true, false) => &["MERGE_MSG", "AUTO_MERGE"],
            (false, true) => &["CHERRY_PICK_HEAD"],
            (false, false) => &["CHERRY_PICK_HEAD", "MERGE_MSG", "AUTO_MERGE"],
        };
        super::state_files_free(self.repo.path(), OP, needed)?;
        let from = bring::From { commit: picked, reference: None, remote: bring::Remote::AsSet, stays: bring::NOTHING };
        let asks = self.is_first.then_some((&from, self.round));
        let made = RefTransaction::creation(worked.tree, "AUTO_MERGE");
        let mut question = Question::new(&mut self.hooks, made, self.cancel);
        let landed = land(
            self.git,
            self.location,
            &self.repo,
            head_tree,
            worked.tree,
            &stages,
            Some(worked.tree),
            None,
            Some(&mut question),
            OP,
            MERGE_WORDING,
            asks,
            nothing_staged,
            self.progress,
            self.cancel,
        )
        .map_err(pick_failed)?;
        drop(question);
        for said in landed.notices {
            // (of the download it is said already when others were committed before)
            if !self.round.of_the_download().contains(&said) || !self.notices.contains(&said) {
                self.notices.push(said);
            }
        }
        self.kept = landed.kept;
        if landed.rewritten {
            let _ = self.hooks.run(
                "post-index-change",
                &["1".into(), "0".into()],
                None,
                &[],
                Strength::Reports,
                self.cancel,
            );
        }
        let git_dir = self.repo.path().to_path_buf();
        let subject_line = summary_of(&commit);
        let late = |run: &Run<'_>, error: anyhow::Error| {
            if run.no_commit { run.staged_too_late(&error) } else { recorded_too_late(&git_dir, picked, &error) }
        };
        let shown = (!self.no_commit).then_some(picked);
        if let Some(rerere) = rerere {
            self.notices.extend(rerere.is_left_out(&self.repo, &worked.conflicted));
            let scissors = self.cleanup.as_deref() == Some("scissors");
            let with_hint = merge_state::conflicts_hint(&message, &worked.conflicted, self.comment, scissors);
            begin(&mut self.hooks, self.cancel, &git_dir, shown, &with_hint, || {
                merge_state::write_pick_stop(&self.repo, shown, &with_hint, Some(worked.tree))
            })
            .map_err(|error| late(self, error))?;
            // Git's standard error (the error line and the hints), then its standard output (what the merge reported)
            let mut text = format!("error: could not apply {short}... {subject_line}");
            if self.advice && self.no_commit {
                text.push_str(
                    "\nhint: after resolving the conflicts, mark the corrected paths\nhint: with 'git add <paths>' or 'git \
                     rm <paths>'\nhint: Disable this message with \"git config set advice.mergeConflict false\"",
                );
            } else if self.advice {
                text.push_str(
                    "\nhint: After resolving the conflicts, mark them with\nhint: \"git add/rm <pathspec>\", then run\n\
                     hint: \"git cherry-pick --continue\".\nhint: You can instead skip this commit with \"git cherry-pick --skip\".\n\
                     hint: To abort and get back to the state before \"git cherry-pick\",\nhint: run \"git cherry-pick --abort\".\n\
                     hint: Disable this message with \"git config set advice.mergeConflict false\"",
                );
            }
            if !worked.report.is_empty() {
                text.push('\n');
                text.push_str(&worked.report.join("\n"));
            }
            return Ok(Step::Stopped { kind: CherryPickStop::Conflicts, paths: worked.conflicted, message: text });
        }
        if self.no_commit {
            write_state_file(&git_dir, "MERGE_MSG", message.as_bytes()).map_err(|error| late(self, error))?;
            return Ok(Step::Applied);
        }
        if worked.tree == head_tree {
            // nothing left to commit: Git stops, as it does after a resolution that leaves nothing
            // (Git's attempt to commit it showed the message in COMMIT_EDITMSG)
            let shown_text = match self.cleanup() {
                Cleanup::Verbatim => message.as_bytes().to_vec(),
                tidy => super::commit::editmsg_text(message.as_bytes(), tidy),
            };
            begin(&mut self.hooks, self.cancel, &git_dir, shown, &message, || {
                set_pseudo(&git_dir, Pseudo::CherryPickHead, picked)
                    .and_then(|()| write_state_file(&git_dir, "MERGE_MSG", message.as_bytes()))
                    .and_then(|()| set_pseudo(&git_dir, Pseudo::AutoMerge, worked.tree))
                    .and_then(|()| write_state_file(&git_dir, "COMMIT_EDITMSG", &shown_text))
            })
            .map_err(|error| late(self, error))?;
            let text = format!(
                "The previous cherry-pick is now empty, possibly due to conflict resolution.\nIf you wish to commit it \
                 anyway, use:\n\n    git commit --allow-empty\n\nOtherwise, please use 'git cherry-pick --skip'\n\
                 On branch {}\nYou are currently cherry-picking commit {short}.\n  (all conflicts fixed: run \"git \
                 cherry-pick --continue\")\n  (use \"git cherry-pick --skip\" to skip this patch)\n  (use \"git \
                 cherry-pick --abort\" to cancel the cherry-pick operation)\n\nnothing to commit, working tree clean",
                self.branch
            );
            return Ok(Step::Stopped { kind: CherryPickStop::Empty, paths: Vec::new(), message: text });
        }
        drop(commit);
        // while it is committed the pick shows as in progress, to the hooks too; a hook that refuses leaves it so
        begin(&mut self.hooks, self.cancel, &git_dir, shown, &message, || {
            set_pseudo(&git_dir, Pseudo::CherryPickHead, picked)
                .and_then(|()| write_state_file(&git_dir, "MERGE_MSG", message.as_bytes()))
        })
        .map_err(|error| late(self, error))?;
        match self.commit_pick(&author.expect("read above for a pick that commits"), &message, worked.tree) {
            Ok(()) => {
                let ids = super::format_of(&self.repo)?;
                if let Err(error) = end_pseudo(&git_dir, Pseudo::CherryPickHead, ids, &mut self.hooks, self.cancel) {
                    let message = not_ended(&super::why(&error));
                    return Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message });
                }
                self.notices.extend(super::state_files::end_message(&git_dir, "MERGE_MSG", "cherry-pick"));
                Ok(Step::Committed)
            }
            Err(error) => match hook_failed(&error) {
                Some(failed) if failed.hook == "reference-transaction" => {
                    let message = format!(
                        "The picked changes are in the files and staged, but not committed. The cherry-pick is in progress: \
                         Continue commits them, and Abort goes back.\n\n{failed}"
                    );
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message })
                }
                Some(failed) => {
                    let mut text = failed.output.trim().to_string();
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    // Git 2.56 ends here (2.46 added `fatal: cherry-pick failed`)
                    text.push_str(&format!("error: '{}' hook failed", failed.hook));
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message: text })
                }
                // Git writes the files and stops at the commit when it knows no identity: the pick stays in progress
                None if error.downcast_ref::<crate::Unsupported>().is_none()
                    && error.to_string().contains("identity unknown") =>
                {
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message: error.to_string() })
                }
                // the files are written and the pick is in progress, which "nothing was changed" would deny
                None if let Some(held) = super::lock_held(&error) => {
                    let message = format!(
                        "Another program is using this repository ({}), so the picked changes are in the files and \
                         staged, but not committed. The cherry-pick is in progress: Continue commits them, and Abort goes \
                         back. {}",
                        held.what(),
                        held.advice()
                    );
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message })
                }
                None if let Some(not_signed) = error.downcast_ref::<NotSigned>() => {
                    let message = format!(
                        "{} The picked changes are in the files and staged. The cherry-pick is in progress: Continue signs \
                         and commits them, and Abort goes back.\n\n{}\nerror: failed to write commit object",
                        not_signed.advice.as_deref().unwrap_or("The commit could not be signed, so it was not made."),
                        not_signed.said.trim_end()
                    );
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message })
                }
                None if let Some(changed) = error.downcast_ref::<ChangedMeanwhile>() => {
                    let message = format!("{changed} The commit was not made. Refresh and look at the changes.");
                    Ok(Step::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message })
                }
                None if crate::is_cancelled(&error) => Ok(Step::Stopped {
                    kind: CherryPickStop::Other,
                    paths: Vec::new(),
                    message:
                        "It was cancelled. The picked changes are in the files and staged, but not committed. The \
                              cherry-pick is in progress: Continue commits them, and Abort goes back."
                            .to_string(),
                }),
                None if error.downcast_ref::<crate::Unsupported>().is_none() => {
                    Err(recorded_too_late(&git_dir, picked, &error))
                }
                None => Err(error),
            },
        }
    }

    /// How the message of a pick that commits at once is cleaned. Without a setting, or with a word that is none, it is
    /// recorded as it is, and tidied when `-x` added to it (tests/native_pick_message.rs).
    fn cleanup(&self) -> Cleanup {
        match self.cleanup.as_deref() {
            Some("strip") => Cleanup::Strip,
            Some("whitespace" | "scissors") => Cleanup::Whitespace,
            Some("verbatim") => Cleanup::Verbatim,
            _ if self.record_origin => Cleanup::Whitespace,
            _ => Cleanup::Verbatim,
        }
    }

    /// The commit of a clean pick: the message, `prepare-commit-msg`, the commit, the branch and `post-commit`.
    fn commit_pick(&mut self, author: &git2::Signature<'static>, message: &str, tree_id: Oid) -> Result<()> {
        let git_dir = self.repo.path().to_path_buf();
        let environment = super::commit::commit_environment(&self.repo);
        // Git writes COMMIT_EDITMSG only to show a message to `prepare-commit-msg`; without that hook the message goes
        // straight into the commit, as picked
        let text = if self.hooks.is_active("prepare-commit-msg") {
            let shown = git_path(&self.repo, "COMMIT_EDITMSG");
            write_state_file(&git_dir, "COMMIT_EDITMSG", message.as_bytes())?;
            self.hooks.run(
                "prepare-commit-msg",
                &[shown, "message".into()],
                None,
                &environment,
                Strength::Aborts,
                self.cancel,
            )?;
            let raw = std::fs::read(git_dir.join("COMMIT_EDITMSG"))
                .map_err(|e| git_error(format!("fatal: could not read COMMIT_EDITMSG: {e}"), 128))?;
            super::commit::text_as_recorded(&raw)
        } else {
            message.to_string()
        };
        // (a message that is empty then is recorded as well)
        let text = cleaned(&self.repo, &text, self.cleanup())?;
        let committer = identity::resolve(self.git, &self.settings, None, Role::Committer)?;
        let committer = identity::signature(self.git, Role::Committer, &committer)?;
        let tree = self.repo.find_tree(tree_id).map_err(|e| super::fatal(&e))?;
        let parent = self.repo.find_commit(self.head).map_err(|e| super::fatal(&e))?;
        if let (Some(_), Some((original, todo))) = (&self.signer, &self.rest) {
            // the program may wait for a person for minutes: what is still to pick is on disk by then, as in Git, so that
            // nothing is lost if the application ends
            write_sequencer(&self.repo, *original, todo, self.options_to_write(), self.head)?;
        }
        let new = NewCommit {
            author,
            author_is_told: false,
            committer: &committer,
            message: &text,
            tree: &tree,
            parents: &[&parent],
        };
        let waiting = Waiting { progress: self.progress, cancellable_after: true, cancel: self.cancel };
        let new_id = signing::create_commit(&self.repo, self.signer.as_ref(), &new, true, waiting)?;
        let reflog = format!("cherry-pick: {}", subject(&text));
        RefTransaction::head_update(Some(self.head), new_id, &format!("refs/heads/{}", self.branch)).around(
            &mut self.hooks,
            self.cancel,
            || move_branch(&self.repo, &self.branch, self.head, new_id, &self.who, &reflog),
        )?;
        self.head = new_id;
        self.created.push(new_id);
        let _ = self.hooks.run("post-commit", &[], None, &environment, Strength::Reports, &Cancel::new());
        Ok(())
    }

    /// Picks `todo` in order. `sequenced`: a `sequencer/` folder is kept for a stop (several commits).
    /// `committed_before`: a commit of this call (the resolved pick that Continue commits) already exists, so a pick that
    /// is refused is a stop with the rest still to do, not an error.
    /// `dropped_first`: Continue or Skip took the item that stopped off the todo list; Git saves the list without it
    /// before it picks, so a pick refused first leaves the shorter list (and the answer stays the error).
    fn run_picks(
        &mut self,
        original_head: Oid,
        todo: &[Oid],
        sequenced: bool,
        committed_before: bool,
        dropped_first: bool,
    ) -> Result<Outcome> {
        for (at, id) in todo.iter().enumerate() {
            self.rest = sequenced.then(|| (original_head, todo[at..].to_vec()));
            self.is_first = at == 0 && (self.retries || !committed_before && !dropped_first);
            let step = match self.pick_step(*id) {
                Ok(step) => step,
                // (nothing has begun: it comes back after the download)
                Err(error) if bring::ends_with_a_list(&error) => return Err(error),
                Err(error) => {
                    let error =
                        crate::partial_clone::told(self.location, crate::write_guard::WriteKind::CherryPick, error);
                    let after_commit = at > 0 || committed_before;
                    let own = error.downcast_ref::<crate::Unsupported>().is_some()
                        || super::partial_write(&error).is_some()
                        || super::lock_held(&error).is_some();
                    // (stopped after its files were written: the rest is still to do, as for a stop)
                    let in_progress = pseudo_bytes(self.repo.path(), Pseudo::CherryPickHead)
                        .is_ok_and(|bytes| bytes.trim_ascii() == id.to_string().as_bytes());
                    if sequenced && (after_commit || in_progress || (dropped_first && !own)) {
                        let _ =
                            write_sequencer(&self.repo, original_head, &todo[at..], self.options_to_write(), self.head);
                    }
                    if sequenced && after_commit {
                        // what the command line does: Git fails after its first commit, a pick is in progress, and the
                        // app is told it stopped (with Git's words, or the engine's own for what it declines), not
                        // that nothing was done
                        if let Some(message) = stopped_after_commit(&error, self.no_commit) {
                            return Ok(Outcome::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message });
                        }
                        if !own {
                            return Ok(Outcome::Stopped {
                                kind: CherryPickStop::Other,
                                paths: Vec::new(),
                                message: error.to_string(),
                            });
                        }
                    }
                    return Err(error);
                }
            };
            if let Step::Stopped { kind, paths, message } = step {
                if sequenced {
                    write_sequencer(&self.repo, original_head, &todo[at..], self.options_to_write(), self.head)?;
                }
                return Ok(Outcome::Stopped { kind, paths, message });
            }
        }
        Ok(Outcome::Done)
    }

    fn result(&self, outcome: Outcome, created: Vec<String>, summary: String) -> Result<CherryPickResult> {
        match outcome {
            Outcome::Done => Ok(CherryPickResult {
                notices: self.notices.clone(),
                ..CherryPickResult::done(said_with(&summary, &self.notices), created)
            }),
            Outcome::Stopped { kind, paths, message } => {
                let message = said_with(&message, &self.notices);
                let state = self.git.read_cherry_pick_state(self.location)?;
                Ok(CherryPickResult {
                    state,
                    stop: Some(kind),
                    conflicted_paths: paths,
                    message,
                    created: Vec::new(),
                    notices: self.notices.clone(),
                })
            }
        }
    }

    /// What `git cherry-pick` prints for the commits it made.
    fn summary(&self) -> String {
        let mut lines = Vec::new();
        for id in &self.created {
            if let Ok(commit) = self.repo.find_commit(*id) {
                lines.push(format!("[{} {}] {}", self.branch, short_id(&self.repo, *id), summary_of(&commit)));
            }
        }
        lines.join("\n")
    }

    fn created_texts(&self) -> Vec<String> {
        self.created.iter().map(|id| id.to_string()).collect()
    }
}

fn summary_of(commit: &git2::Commit<'_>) -> String {
    merge_state::picked_subject(commit)
}

fn short_id(repo: &Repository, id: Oid) -> String {
    repo.find_object(id, None)
        .ok()
        .and_then(|object| object.short_id().ok())
        .and_then(|buf| buf.as_str().ok().map(str::to_string))
        .unwrap_or_else(|| id.to_string()[..7].to_string())
}

/// What the app is told when a pick that the engine declines by name, or a lock another program holds, comes after a
/// commit of the same call: the branch has moved and a cherry-pick is in progress, which "nothing was changed" would
/// deny. `None` for every other error (a Git error stands in its own words, a partial write says it stopped halfway).
fn stopped_after_commit(error: &anyhow::Error, no_commit: bool) -> Option<String> {
    const COMMITTED: &str = " The commits before it are picked and the cherry-pick is in progress. Continue tries this one \
                        again, Skip leaves it out, and Abort goes back to where the picking began.";
    const STAGED: &str = " The commits before it are in the files and staged, and the cherry-pick is in progress. Commit \
                          them to go on with the rest without this one, or Abort goes back to where the picking began.";
    let tail = if no_commit { STAGED } else { COMMITTED };
    if let Some(unsupported) = crate::unsupported(error) {
        let reason = unsupported.requirement.trim_end_matches('.');
        let reason = reason.strip_suffix("; nothing was changed").unwrap_or(reason);
        // the decline's own "Nothing was changed." is no longer true: a commit was made in this call
        let reason = reason.replace(" Nothing was changed.", "").replace(" Nothing was changed", "");
        let mut chars = reason.chars();
        let reason = match (chars.next(), chars.next()) {
            (Some(first), Some(second)) if first.is_uppercase() && second.is_lowercase() => {
                format!("{}{}", first.to_lowercase(), &reason[first.len_utf8()..])
            }
            _ => reason,
        };
        let unsupported = crate::Unsupported { requirement: reason, ..unsupported.clone() };
        return Some(format!("{unsupported}{tail}"));
    }
    if let Some(failed) = hook_failed(error) {
        return Some(format!("The next pick did not go ahead.{tail}\n\n{failed}"));
    }
    if crate::is_cancelled(error) {
        return Some(format!("It was cancelled before the next pick.{tail}"));
    }
    let held = super::lock_held(error)?;
    let advice = if no_commit { " To pick it, abort and start again in a moment." } else { "" };
    Some(format!(
        "Another program is using this repository ({}), so the next pick did not go ahead.{tail}{advice} {}",
        held.what(),
        held.advice()
    ))
}

/// A pick whose files are written and staged, and which could not be recorded.
fn recorded_too_late(git_dir: &Path, picked: Oid, error: &anyhow::Error) -> anyhow::Error {
    let in_progress = pseudo_bytes(git_dir, Pseudo::CherryPickHead)
        .is_ok_and(|bytes| bytes.trim_ascii() == picked.to_string().as_bytes());
    let state = if in_progress && !git_dir.join("MERGE_MSG").exists() {
        "The picked changes are in the files, and the cherry-pick is in progress, but its message could not be saved: commit \
         with a message, or Abort goes back"
    } else if in_progress {
        "The picked changes are in the files, and the cherry-pick is in progress: Continue or commit goes on with it, and \
         Abort goes back"
    } else {
        "The picked changes are in the files, but they do not show as a cherry-pick: commit them, or discard them and pick \
         the commit again"
    };
    super::partial_error(OP, format!("{state}. Cause: {}.", super::why(error)))
}

/// Git's words for a pick that was refused, with its last line.
fn pick_failed(error: anyhow::Error) -> anyhow::Error {
    if says_all(&error) || bring::ends_with_a_list(&error) {
        return error;
    }
    git_error(format!("{}\nfatal: cherry-pick failed", error.to_string().trim_end()), 128)
}

/// The options of `sequencer/opts` that a cherry-pick started here can have.
struct Written {
    no_commit: bool,
    record_origin: bool,
    signed: bool,
}

/// `sequencer/head`, `todo`, `opts` and `abort-safety` for the commits still to pick (the one that stopped first).
/// `options`: what it was started with, to be written; `None`: a sequence that goes on keeps the options it has.
fn write_sequencer(
    repo: &Repository,
    original: Oid,
    todo: &[Oid],
    options: Option<Written>,
    current: Oid,
) -> Result<()> {
    let folder = repo.path().join("sequencer");
    // (in a shared repository the folder and `abort-safety` are their owner's all the same, as with Git)
    std::fs::create_dir_all(&folder)
        .map_err(|e| git_error(format!("fatal: could not create the sequencer folder: {e}"), 128))?;
    let mut lines = String::new();
    for id in todo {
        let commit = repo.find_commit(*id).map_err(|e| super::fatal(&e))?;
        lines.push_str(&format!("pick {} {}\n", short_id(repo, *id), summary_of(&commit)));
    }
    let write = |name: &str, text: &str| {
        let whole = || super::lock_file::write_whole(&folder.join(name), text.as_bytes(), None);
        super::failpoint(&format!("pick:sequencer-{name}"))
            .and_then(|()| if name == "abort-safety" { super::sharing::as_umask(whole) } else { whole() })
            .map_err(|e| git_error(format!("fatal: could not write sequencer/{name}: {e}"), 128))
    };
    // The options first: a list without them would be gone on with as one that commits.
    match options {
        // (one that is there is from another sequence)
        Some(Written { no_commit: false, record_origin: false, signed: false }) => {
            let _ = std::fs::remove_file(folder.join("opts"));
        }
        Some(Written { no_commit, record_origin, signed }) => {
            let mut text = "[options]\n".to_string();
            if no_commit {
                text.push_str("\tno-commit = true\n");
            }
            if record_origin {
                text.push_str("\trecord-origin = true\n");
            }
            if signed {
                // no key: that of the settings
                text.push_str("\tgpg-sign = \n");
            }
            write("opts", &text)?;
        }
        None => {}
    }
    write("head", &format!("{original}\n"))?;
    write("todo", &lines)?;
    write("abort-safety", &format!("{current}\n"))?;
    Ok(())
}

/// Writes what shows the pick of `picked` as in progress, once the hook has agreed to `CHERRY_PICK_HEAD` (`None`: a pick that
/// commits nothing has none). When it does not, the message is left for the commit, as Git leaves it.
fn begin(
    hooks: &mut HookSet,
    cancel: &Cancel,
    git_dir: &Path,
    picked: Option<Oid>,
    message: &str,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Some(picked) = picked else { return write() };
    let begun = RefTransaction::creation(picked, "CHERRY_PICK_HEAD").around(hooks, cancel, write);
    begun.inspect_err(|error| {
        if hook_failed(error).is_some() || crate::is_cancelled(error) {
            let _ = write_state_file(git_dir, "MERGE_MSG", message.as_bytes());
        }
    })
}

/// The commit is made, and `CHERRY_PICK_HEAD` stays.
fn not_ended(why: &str) -> String {
    format!(
        "The commit was made, but the cherry-pick still shows as in progress. Skip ends it and keeps the commit.\n\n{why}"
    )
}

/// The commits of HEAD that `since` does not have, oldest first.
fn created_since(repo: &Repository, since: Option<Oid>, head: Oid) -> Vec<String> {
    let Ok(mut walk) = repo.revwalk() else { return Vec::new() };
    let _ = walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE);
    if walk.push(head).is_err() {
        return Vec::new();
    }
    if let Some(since) = since {
        let _ = walk.hide(since);
    }
    walk.flatten().map(|id| id.to_string()).collect()
}

// ------------------------------------------------------------------------------------------------------- start

/// One run of [`bring::rounds`]: `git cherry-pick [-x] [-m n] [--no-commit] <commits...>` with HEAD on a branch.
pub(crate) fn cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    commits: &[String],
    options: &CherryPickOptions,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<CherryPickResult> {
    cancel.check()?;
    let mut run = super::declined::before_any_change(
        Run::open(git, location, options, progress, cancel, round).and_then(|run| {
            super::stopped_switch::before_write(git, &run.repo, cancel)?;
            // (nothing is committed with `--no-commit`)
            if options.no_commit { Ok(run) } else { run.with_signer(None) }
        }),
    )?;
    run.would_sign = options.no_commit
        && crate::config_value::flag(&run.repo.config()?, "commit.gpgSign").unsupported(OP)? == Some(true);
    let mut picked: Vec<Oid> = Vec::new();
    let ids = super::format_of(&run.repo)?;
    for text in commits {
        let id = ids.parse(text).map_err(|e| super::fatal(&e))?;
        let commit = run.repo.find_commit(id).map_err(|_| git_error(format!("fatal: bad object {text}"), 128))?;
        picked.push(commit.id());
    }
    if run.no_commit && picked.len() > 1 {
        let index = run.repo.index().map_err(|e| super::fatal(&e))?;
        // (0x2000: added with `git add -N`)
        if let Some(entry) = index.iter().find(|entry| entry.flags_extended & 0x2000 != 0) {
            return Err(unsupported_error(
                OP.to_string(),
                format!(
                    "{} was added with `git add -N`, and after a conflict neither Skip nor Abort would go through; nothing was \
                     changed. Commit it or take it out of the index first, or pick the commits one by one",
                    String::from_utf8_lossy(&entry.path)
                ),
            ));
        }
    }
    // (a stop of several can be skipped or aborted, and Git resets the index then: with it goes what was staged before)
    if run.no_commit && picked.len() > 1 && !staged_paths(&run.repo, run.head_tree()?)?.is_empty() {
        return Err(unsupported_error(
            OP.to_string(),
            "there are staged changes, and Skip or Abort after a conflict would throw them away with the commits' changes; \
             nothing was changed. Commit or unstage them first, or pick the commits one by one"
                .to_string(),
        ));
    }
    if picked.len() > 1 && picked.iter().any(|id| run.repo.find_commit(*id).is_ok_and(|c| c.parent_count() > 1)) {
        return Err(unsupported_error(
            OP.to_string(),
            "one of them is a merge commit, which needs a choice of the side to compare it with; nothing was changed. Pick \
             that one on its own"
                .to_string(),
        ));
    }
    let mut opened = picked.iter().filter_map(|id| run.repo.find_commit(*id).ok());
    if picked.len() > 1
        && let Some(first) = opened.find(|commit| commit.parent_count() == 0)
    {
        cut_off::refuse_at_a_cut(&first, OP)?;
        // Git picks it; here it is declined before anything is picked, so that nothing is left half done
        return Err(unsupported_error(
            OP.to_string(),
            "one of them is the first commit of its history, so there is no commit before it to compare it with; nothing was \
             changed"
                .to_string(),
        ));
    }
    if picked.len() > 1 {
        // Git starts with no `sequencer` there at all, and says this of each.
        if super::state_files::sequence_is_a_link(run.repo.path()) {
            return Err(git_error(
                "error: could not create sequencer directory '.git/sequencer': File exists (it is a link; nothing was changed. \
                 Remove the link and try again)\nfatal: cherry-pick failed",
                128,
            ));
        }
        run.large_files_ahead(run.our_tree(), &picked, "nothing was picked, and nothing was changed")?;
    }
    let original = run.head;
    let outcome = run.run_picks(original, &picked, picked.len() > 1, false, false)?;
    if matches!(outcome, Outcome::Done) && picked.len() > 1 {
        let left = super::state_files::end_sequence(run.repo.path(), super::state_files::PICK);
        run.notices.extend(left);
    }
    let summary = run.summary();
    let created = run.created_texts();
    run.result(outcome, created, summary)
}

// -------------------------------------------------------------------------------------------- continue and skip

/// `git cherry-pick --continue`.
pub(crate) fn continue_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<CherryPickResult> {
    step(git, location, None, progress, cancel, round)
}

/// `git cherry-pick --skip`.
pub(crate) fn skip_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    seen: &AsSeen<'_>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<CherryPickResult> {
    step(git, location, Some(Skip { seen }), progress, cancel, round)
}

/// Whether a cherry-pick stopped on a commit (`CHERRY_PICK_HEAD`). The error: there is one, and it says nothing.
fn stopped_on_pick(git_dir: &Path) -> Result<bool> {
    match pseudo_bytes(git_dir, Pseudo::CherryPickHead) {
        Ok(bytes) if std::str::from_utf8(&bytes).is_ok_and(|text| is_object_id(text.trim())) => Ok(true),
        Ok(_) => Err(damaged("CHERRY_PICK_HEAD", "names no commit")),
        Err(error) if is_not_there(&error) => Ok(false),
        Err(error) => Err(damaged("CHERRY_PICK_HEAD", &format!("cannot be read ({error})"))),
    }
}

/// `sequencer/todo`: several commits were asked for.
fn list_of_picks(git_dir: &Path) -> Result<Option<String>> {
    Ok(state_bytes(git_dir, "sequencer/todo")?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

/// The commits that `sequencer/todo` names, none when it is a revert's. A line that is not understood is an error: its
/// commit would be left out without a word.
fn picks_in(text: &str) -> Result<Vec<String>> {
    if text.trim().is_empty() {
        return Err(damaged("sequencer/todo", "lists no commit"));
    }
    let mut picks = Vec::new();
    for (at, line) in text.lines().map(str::trim).enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split(' ').filter(|word| !word.is_empty());
        match (words.next(), words.next()) {
            (Some("pick" | "p" | "revert" | "r"), Some(commit)) => picks.push(commit.to_string()),
            _ => return Err(damaged("sequencer/todo", &format!("cannot be understood in line {}", at + 1))),
        }
    }
    if text.lines().any(is_revert) {
        picks.clear();
    }
    Ok(picks)
}

/// Said after a Skip in a cherry-pick that commits nothing: Git's `reset --merge` takes out everything that is staged.
const SKIPPED_TOO: &str = "Changes of commits picked before the skipped one that were not committed are gone too. Pick those \
                           commits again to have them back.";

/// `sequencer/opts`: what the cherry-pick was started with.
#[derive(Default)]
struct Started {
    record_origin: bool,
    mainline: Option<u32>,
    no_commit: bool,
    /// `--edit`: the commit of the resolved pick opens an editor too.
    edit: bool,
    /// `--gpg-sign`, or `commit.gpgSign` at the start: the key, empty for that of the settings.
    gpg_sign: Option<String>,
    /// The others that change what is made of the commits still to pick, as they are written on the command line.
    not_done: Vec<String>,
}

fn started_with(git_dir: &Path) -> Result<Started> {
    const FILE: &str = "sequencer/opts";
    let mut started = Started::default();
    if state_bytes(git_dir, FILE)?.is_none() {
        return Ok(started);
    }
    let unread = |error: git2::Error| damaged(FILE, &format!("cannot be understood ({})", error.message()));
    let config = git2::Config::open(&git_dir.join("sequencer").join("opts")).map_err(unread)?;
    let mut entries = config.entries(None).map_err(unread)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unread)?;
        let unusable = || damaged(FILE, "has a line that Git does not write there");
        let (Ok(key), Some(Ok(value))) = (entry.name(), entry.has_value().then(|| entry.value())) else {
            return Err(unusable());
        };
        let name = key.strip_prefix("options.").ok_or_else(unusable)?;
        let is_on = || crate::config_value::boolean(value).ok_or_else(unusable);
        match name {
            "record-origin" => started.record_origin = is_on()?,
            "no-commit" => started.no_commit = is_on()?,
            "edit" => started.edit = is_on()?,
            "mainline" => {
                started.mainline = Some(value.parse().ok().filter(|parent| *parent > 0).ok_or_else(unusable)?);
            }
            // the merge that is made anyway
            "strategy" if value == "ort" => {}
            "strategy" | "strategy-option" => started.not_done.push(format!("--{name}={value}")),
            "gpg-sign" => started.gpg_sign = Some(value.to_string()),
            "default-msg-cleanup" => started.not_done.push(format!("--cleanup={value}")),
            "allow-rerere-auto" => {
                let no = if is_on()? { "" } else { "no-" };
                started.not_done.push(format!("--{no}rerere-autoupdate"));
            }
            "signoff"
            | "allow-ff"
            | "allow-empty"
            | "allow-empty-message"
            | "drop-redundant-commits"
            | "keep-redundant-commits" => {
                if is_on()? {
                    started.not_done.push(match name {
                        "allow-ff" => "--ff".to_string(),
                        "drop-redundant-commits" => "--empty=drop".to_string(),
                        _ => format!("--{name}"),
                    });
                }
            }
            _ => return Err(unusable()),
        }
    }
    Ok(started)
}

fn is_revert(line: &str) -> bool {
    matches!(line.split_whitespace().next(), Some("revert" | "r"))
}

/// A file of the stopped cherry-pick; `None` only when it is not there.
fn state_bytes(git_dir: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    match std::fs::read(git_dir.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_not_there(&error) => Ok(None),
        Err(error) => Err(damaged(name, &format!("cannot be read ({error})"))),
    }
}

fn is_not_there(error: &std::io::Error) -> bool {
    matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
}

/// What Continue could not read or understand of a stopped cherry-pick, naming the file; `None` when it can read all
/// of it.
pub(crate) fn unreadable(git_dir: &Path) -> Option<String> {
    let check = || -> Result<()> {
        let todo = list_of_picks(git_dir)?;
        todo.as_deref().map(picks_in).transpose()?;
        stopped_on_pick(git_dir)?;
        let _ = state_bytes(git_dir, "MERGE_MSG")?;
        started_with(git_dir)?;
        if todo.is_some() {
            const FILE: &str = "sequencer/head";
            let head = state_bytes(git_dir, FILE)?;
            if !head.is_some_and(|bytes| std::str::from_utf8(&bytes).is_ok_and(|text| is_object_id(text.trim()))) {
                return Err(damaged(FILE, "names no commit"));
            }
        }
        Ok(())
    };
    let said = without_way_out(&check().err()?);
    let said = said.strip_prefix("fatal: the cherry-pick in progress: ").unwrap_or(&said);
    Some(said.split(". Nothing was changed").next().unwrap_or(said).trim_end_matches('.').to_string())
}

/// Abort asks for less than Continue and Skip, so it is the way out.
fn damaged(name: &str, what: &str) -> anyhow::Error {
    let text = format!(
        "fatal: the cherry-pick in progress: {name} {what}. Nothing was changed. Put that file right and try again, or \
         abort the cherry-pick."
    );
    git_error(text, 128)
}

/// A damage that Abort cannot go on with either: Git's words or ours, and how to end the cherry-pick by hand, which is what
/// `git cherry-pick --quit` does.
fn no_way_back(git_dir: &Path, said: &str) -> anyhow::Error {
    let shown = |name: &str| git_dir.join(name).display().to_string().replace('\\', "/");
    let text = format!(
        "{said}\nNothing was changed. To end the cherry-pick and keep the branch and the files as they are now, delete {} and \
         {}, if they are there.",
        shown("CHERRY_PICK_HEAD"),
        shown("sequencer")
    );
    git_error(text, 128)
}

/// The commit that stopped is dropped. `seen`: what the person looked at, if it was shown.
struct Skip<'a> {
    seen: &'a AsSeen<'a>,
}

fn step(
    git: &Git,
    location: &RepositoryLocation,
    skipped: Option<Skip<'_>>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<CherryPickResult> {
    cancel.check()?;
    let skip = skipped.is_some();
    let git_dir = location.git_directory.clone();
    let todo = list_of_picks(&git_dir)?;
    let sequenced = todo.is_some();
    let picks = todo.as_deref().map(picks_in).transpose()?.unwrap_or_default();
    // Skip drops the pick that stopped: with a list it is the first there, whatever `CHERRY_PICK_HEAD` says. Git goes on
    // over a folder in its place; over a broken file it can only end a list, as its next pick cannot write the reference
    let skips_unnamed = skip && (picks.len() == 1 || (picks.len() > 1 && git_dir.join("CHERRY_PICK_HEAD").is_dir()));
    let (stopped_on_pick, unnamed) = match stopped_on_pick(&git_dir) {
        Ok(stopped) => (stopped, false),
        Err(_) if skips_unnamed => (false, true),
        Err(error) if sequenced => return Err(error),
        Err(error) => return Err(no_way_back(&git_dir, &without_way_out(&error))),
    };
    if !stopped_on_pick && picks.is_empty() {
        return Err(git_error("No cherry-pick is in progress.", -1));
    }
    let _ = state_bytes(&git_dir, "MERGE_MSG")?;
    let started = started_with(&git_dir)?;
    let options = CherryPickOptions {
        record_origin: started.record_origin,
        no_commit: started.no_commit,
        mainline: started.mainline,
    };
    let mut run = super::declined::before_any_change(Run::open(git, location, &options, progress, cancel, round))?;
    run.continued = true;
    run.seen = skipped.map(|skipped| skipped.seen);
    let before = run.head;
    // (without it a later stop would write another start, and an abort then goes back to the wrong commit)
    let original = if sequenced { Some(start_of_sequence(&run.repo, &git_dir)?) } else { None };
    // Git's sequencer takes only `pick` lines in a cherry-pick's todo: a hand-edited list with a blank, white-space or
    // comment line is refused the way it words a todo of another kind (a revert's). Continue stops before it commits;
    // Skip first does its `reset --merge` (below), then stops. `sequencer/` stays.
    let bad_todo = todo.as_deref().is_some_and(|text| {
        let text = text.strip_suffix('\n').unwrap_or(text);
        text.split('\n').any(|line| line.trim().is_empty() || line.starts_with('#') || is_revert(line))
    });
    let bad_todo_error = || git_error("error: cannot cherry-pick during a revert.\nfatal: cherry-pick failed", 128);
    if bad_todo && !skip {
        return Err(bad_todo_error());
    }
    let mut remaining: Vec<Oid> = picks
        .iter()
        .map(|pick| {
            let commit = run.repo.revparse_single(pick).and_then(|object| object.peel_to_commit());
            commit.map(|commit| commit.id()).map_err(|_| {
                damaged("sequencer/todo", &format!("lists '{pick}', which is no commit of this repository"))
            })
        })
        .collect::<Result<_>>()?;
    // A pick that was refused before it began is picked now. (Git leaves it out without a word.) Not with `--no-commit`,
    // where nothing tells it from a conflict that was resolved and committed: picked again, that would conflict once more.
    let left = match remaining.first() {
        Some(first) if !skip && !stopped_on_pick && !started.no_commit => run.left_at(*first, original),
        _ => Left::Done,
    };
    let again = left == Left::Refused;
    let ahead = remaining.get(usize::from(!again)..).unwrap_or_default().to_vec();
    let mut not_done = if !ahead.is_empty() { started.not_done } else { Vec::new() };
    if started.edit && (!skip || !ahead.is_empty()) {
        not_done.push("--edit".to_string());
    }
    if !not_done.is_empty() {
        return Err(unsupported_error(
            OP.to_string(),
            format!(
                "it was started with {}, which is not followed here; nothing was changed. Abort it, or finish it with the \
                 program that started it",
                not_done.join(" ")
            ),
        ));
    }
    if !ahead.is_empty() && !started.no_commit {
        run = super::declined::before_any_change(run.with_signer(started.gpg_sign.as_deref()))?;
    }
    // the large files of those that are picked now (the one that stopped is taken back by Skip and committed by Continue)
    if ahead.len() > usize::from(again) {
        let start = if skip { run.head_tree() } else { run.staged_tree() };
        run.large_files_ahead(start, &ahead, "no further commit was picked, and nothing was changed")?;
        run.notices.extend(run.round.of_the_download().iter().cloned());
    }
    // a pick that was refused before it began leaves no pick head, but HEAD where the sequence left it and the item
    // first in the list: skipping it is a `reset --merge` to HEAD, and the item goes (below)
    let refused_pick = skip && !stopped_on_pick && sequenced && sequencer_is_at_head(&git_dir, run.head)?;
    if stopped_on_pick || refused_pick {
        if skip {
            let gone = run.no_commit && run.staged_beside_conflicts()?;
            reset_merge(&mut run, before, SKIP_PICK).map_err(|error| {
                if error.downcast_ref::<crate::Unsupported>().is_some()
                    || is_other_pick(&error)
                    || super::partial_write(&error).is_some()
                    || super::lock_held(&error).is_some()
                    || bring::ends_with_a_list(&error)
                {
                    return error;
                }
                with_advice(git_error(
                    format!(
                        "{}\nerror: failed to skip the commit\nfatal: cherry-pick failed",
                        error.to_string().trim_end()
                    ),
                    128,
                ))
            })?;
            if gone {
                run.notices.push(SKIPPED_TOO.to_string());
            }
            run.end_pick("skip")?;
            if bad_todo {
                // the command-line engine reports this one as a stop (the skip itself was done)
                let message = "error: cannot cherry-pick during a revert.\nfatal: cherry-pick failed".to_string();
                let outcome = Outcome::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message };
                return run.result(outcome, Vec::new(), String::new());
            }
        } else {
            // the commit of the resolved pick: Git runs `git commit`, so the engine's own commit is the answer
            let committed = super::commit::commit_resolved_pick(git, location, progress, cancel);
            let outcome = committed?;
            let id = super::format_of(&run.repo)?.parse(&outcome.id).map_err(|e| {
                super::partial_error(
                    OP,
                    format!("The commit was made, but its id was not understood ({}).", e.message()),
                )
            })?;
            run.head = id;
            run.created.push(id);
            if pseudo_is_set(&git_dir, Pseudo::CherryPickHead).unwrap_or(false) {
                // (the commit has asked the hook, and does not fail for it)
                let why = outcome.hooks.into_iter().rfind(|run| run.hook == "reference-transaction" && run.code != 0);
                let why =
                    why.map_or_else(|| "It could not be removed.".to_string(), |run| HookFailed::from(run).to_string());
                if let Some(start) = original {
                    write_sequencer(&run.repo, start, &remaining, None, id)?;
                }
                let created = created_since(&run.repo, Some(original.unwrap_or(before)), id);
                let stopped =
                    Outcome::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message: not_ended(&why) };
                return run.result(stopped, created, String::new());
            }
            run.notices.extend(super::state_files::end_pick(&git_dir, super::state_files::PICK));
        }
    } else if skip {
        // the person committed the pick: HEAD is not where the sequence left it, or there is no sequence; Git has
        // nothing to skip
        let config = run.repo.config()?;
        let hint = config.get_bool("advice.resolveConflict").unwrap_or(true);
        drop(config);
        let mut text = "error: there is nothing to skip".to_string();
        if hint {
            text.push_str("\nhint: have you committed already?\nhint: try \"git cherry-pick --continue\"");
        }
        text.push_str("\nfatal: cherry-pick failed");
        return Err(git_error(text, 128));
    } else {
        // the person committed the pick themselves, or it commits nothing; what is staged now must be nothing
        let index = run.repo.read_index()?;
        if index.has_conflicts() {
            let mut text = "error: Cherry-picking is not possible because you have unmerged files.".to_string();
            if run.repo.config()?.get_bool("advice.resolveConflict").unwrap_or(true) {
                text.push_str(
                    "\nhint: Fix them up in the work tree, and then use 'git add/rm <file>'\nhint: as appropriate to mark \
                     resolution and make a commit.",
                );
            }
            text.push_str("\nfatal: cherry-pick failed");
            return Err(git_error(text, 128));
        }
        let head_tree = run.head_tree()?;
        if !staged_in(&run.repo, &index, head_tree)?.is_empty() {
            return Err(git_error(
                "error: your local changes would be overwritten by cherry-pick.\nhint: commit your changes or stash \
                 them to proceed.\nfatal: cherry-pick failed",
                128,
            ));
        }
    }
    // the item that stopped is the first of the todo; it is done (committed, skipped or put aside), or was never begun
    let dropped = sequenced && !remaining.is_empty() && !again;
    if dropped {
        let first = remaining.remove(0);
        if left == Left::PutAside {
            let commit = run.repo.find_commit(first).map_err(|e| super::fatal(&e))?;
            run.notices.push(format!(
                "{} ({}) was not picked again: it was put aside with a reset. Pick it alone if you still want it.",
                short_id(&run.repo, first),
                summary_of(&commit)
            ));
        }
    }
    let start = original.unwrap_or(before);
    let outcome = if remaining.is_empty() {
        Outcome::Done
    } else {
        // (refused a second time, it is the same stop as the first time: after commits of the list, not before all of them)
        let committed = stopped_on_pick || unnamed || !run.created.is_empty() || (again && run.head != start);
        run.retries = again;
        let picked = run.run_picks(start, &remaining, true, committed, dropped);
        // (what a skip kept is said only here)
        picked.map_err(|error| with_notices(error, &run.notices))?
    };
    if matches!(outcome, Outcome::Done) {
        run.notices.extend(super::state_files::end_sequence(&git_dir, super::state_files::PICK));
    }
    // (without a commit there is none that they could come back after)
    if !run.no_commit {
        run.notices.extend(super::abort::bring_back(git, location, &run.repo, &mut run.hooks, cancel));
    }
    let created = created_since(&run.repo, Some(start), run.head);
    let summary = run.summary();
    run.result(outcome, created, summary)
}

/// The refusal [`damaged`] made, without its last sentence.
fn without_way_out(error: &anyhow::Error) -> String {
    let said = error.to_string();
    said.split(" Nothing was changed.").next().unwrap_or(&said).to_string()
}

/// The commit `sequencer/head` names: where the sequence began.
fn start_of_sequence(repo: &Repository, git_dir: &Path) -> Result<Oid> {
    const FILE: &str = "sequencer/head";
    let bytes = state_bytes(git_dir, FILE).map_err(|error| no_way_back(git_dir, &without_way_out(&error)))?;
    let ids = super::format_of(repo)?;
    let id = bytes.as_deref().and_then(|bytes| ids.parse(std::str::from_utf8(bytes).ok()?.trim()).ok());
    id.filter(|id| repo.find_commit(*id).is_ok())
        .ok_or_else(|| no_way_back(git_dir, &without_way_out(&damaged(FILE, "names no commit of this repository"))))
}

/// The id `sequencer/abort-safety` holds. Git reads the first digits, as many as an id has, and does not look at what follows.
fn abort_safety_in(bytes: &[u8], ids: Format) -> Option<Oid> {
    ids.parse(std::str::from_utf8(bytes.trim_ascii().get(..ids.hex_len())?).ok()?).ok()
}

/// Whether `sequencer/abort-safety` names `head`: nothing was committed since the sequence last did. Git stops too when the
/// file is there and holds no id; without the file it takes HEAD for moved.
fn sequencer_is_at_head(git_dir: &Path, head: Oid) -> Result<bool> {
    const FILE: &str = "sequencer/abort-safety";
    let Some(bytes) = state_bytes(git_dir, FILE)? else { return Ok(false) };
    Ok(abort_safety_in(&bytes, Format::of_id(head)).ok_or_else(|| damaged(FILE, "names no commit"))? == head)
}

// ------------------------------------------------------------------------------------------------------- abort

/// `git cherry-pick --abort`: back to where the sequence began (several commits) or to HEAD (one commit). Returns what Git
/// warns of: the files left as they are, or that nothing was taken back. One run of [`bring::rounds`].
pub(crate) fn abort_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    seen: &AsSeen<'_>,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<Vec<String>> {
    cancel.check()?;
    let git_dir = location.git_directory.clone();
    // Git asks for `sequencer/head`, `sequencer/abort-safety` and, for a single pick, `CHERRY_PICK_HEAD`, and for nothing
    // else: an abort is the way out of what is damaged
    let on_pick = stopped_on_pick(&git_dir);
    let todo = list_of_picks(&git_dir);
    let reverts = matches!(&todo, Ok(Some(text)) if text.lines().any(is_revert));
    let sequenced = !matches!(todo, Ok(None)) || git_dir.join("sequencer").join("head").exists();
    if !matches!(on_pick, Ok(true)) && (reverts || !sequenced) {
        return Err(match on_pick {
            Err(error) if !reverts => no_way_back(&git_dir, &without_way_out(&error)),
            _ => git_error("error: no cherry-pick or revert in progress\nfatal: cherry-pick failed", 128),
        });
    }
    let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
    let mut run = super::declined::before_any_change(Run::open(git, location, &options, progress, cancel, round))?;
    run.seen = Some(seen);
    let target = if sequenced {
        let original = start_of_sequence(&run.repo, &git_dir)?;
        // Git stops, with the sequence kept, when the file is there and says nothing it can use
        let safety = git_dir.join("sequencer").join("abort-safety");
        let shown = safety.display().to_string().replace('\\', "/");
        let safe = match std::fs::read(&safety) {
            Ok(bytes) => {
                let id = abort_safety_in(&bytes, super::format_of(&run.repo)?);
                Some(id.ok_or_else(|| no_way_back(&git_dir, &format!("fatal: could not parse {shown}")))?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                let reason = super::path_removal::reason(&error);
                return Err(no_way_back(&git_dir, &format!("fatal: could not read '{shown}': {reason}")));
            }
        };
        if safe != Some(run.head) {
            // Git warns ("You seem to have moved HEAD. Not rewinding, check your HEAD!"), leaves the files and HEAD
            // alone, removes the sequencer folder and succeeds: the pick is over, whatever the person committed stays
            seen.refuse_other()?;
            let mut notices = vec![crate::cherry_pick::HEAD_MOVED.to_string()];
            notices.extend(super::state_files::end_sequence(&git_dir, super::state_files::ABORT));
            if on_pick.is_err() {
                notices.extend(super::state_files::end_pick(&git_dir, super::state_files::ABORT));
            }
            return Ok(notices);
        }
        original
    } else {
        run.head
    };
    let was = run.head;
    // a sequence ends with Git's `fatal: cherry-pick failed` when it cannot go back; a single pick's abort has no such line
    reset_merge(&mut run, target, ABORT_PICK).map_err(|error| match sequenced && !is_other_pick(&error) {
        true => with_advice(pick_failed(error)),
        false => with_advice(error),
    })?;
    run.end_pick("abort")?;
    run.notices.extend(super::state_files::end_sequence(&git_dir, super::state_files::ABORT));
    run.notices.extend(super::submodules_left::notes_between(&run.repo, was, target));
    Ok(run.notices)
}

/// [`super::abort::staged_lost_with_pick`] and [`super::abort::edited_lost_with_pick`] for a checkout.
pub(crate) fn lost(git: &Git, location: &RepositoryLocation, held: &mut Held) -> Result<LostWithPick> {
    let repo = super::open_for_write(git, location, LOSE_PICK)?;
    let _keeping = super::kept_trees::keep(&repo);
    let mut index = repo.read_index().map_err(|e| super::fatal(&e))?;
    Ok(LostWithPick {
        staged: super::abort::staged_lost_with_pick(&repo, &mut index)?,
        in_conflict: super::abort::edited_lost_with_pick(git, &repo, &index, held)?,
    })
}

impl Run<'_> {
    /// After [`reset_merge`]: the pick is over. It is not when the hook keeps `CHERRY_PICK_HEAD`. `verb`: abort or skip.
    fn end_pick(&mut self, verb: &str) -> Result<()> {
        let git_dir = self.repo.path().to_path_buf();
        let ids = super::format_of(&self.repo)?;
        end_pseudo(&git_dir, Pseudo::CherryPickHead, ids, &mut self.hooks, self.cancel).map_err(|error| {
            super::partial_error(
                &format!("{verb} the cherry-pick"),
                format!(
                    "The files are back as they were, but the cherry-pick still shows as in progress. Try again to finish. \
                     Cause: {}.",
                    super::why(&error)
                ),
            )
        })?;
        let what = if verb == "abort" { super::state_files::ABORT } else { super::state_files::SKIP };
        self.notices.extend(super::state_files::end_pick(&git_dir, what));
        self.notices.extend(end_auto_merge(&git_dir, ids, &mut self.hooks, self.cancel));
        // (as each `git reset`: changes that a merge has put aside go to the stash list)
        self.notices.extend(super::branches::leave_branch_state(self.git, &self.repo, &mut self.hooks, self.cancel));
        Ok(())
    }
}

/// `git reset --merge <target>` ([`super::abort::go_back`]), and HEAD's branch moves to `target`. The reflog names
/// `target` as Git's `reset --merge <id>` does, and ORIG_HEAD is the old HEAD. `asked`: the abort or the skip, for a refusal.
fn reset_merge(run: &mut Run<'_>, target: Oid, asked: &str) -> Result<()> {
    let repo = &run.repo;
    let label = target.to_string();
    let how = GoBack {
        git: run.git,
        location: run.location,
        operation: asked,
        label: &label,
        target,
        left: super::abort::tree_left(repo, "CHERRY_PICK_HEAD"),
        progress: run.progress,
        cancel: run.cancel,
        round: run.round,
    };
    super::state_files_free(repo.path(), "abort or skip the cherry-pick", &["ORIG_HEAD"])?;
    // (now nothing gets in between: a file saved from here on is not what was taken over)
    let went = go_back(&how, repo, &|known| run.seen.map_or(Ok(()), |seen| seen.refuse_other_locked(known)))?;
    run.notices.extend(went.notices.iter().cloned());
    if went.rewritten {
        let _ = run.hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, run.cancel);
    }
    let message = format!("reset: moving to {label}");
    let stopped = |error: anyhow::Error| match super::lock_held(&error) {
        Some(held) => super::partial_error(
            "abort or skip the cherry-pick",
            format!(
                "Another program is using this repository ({}): the files are back as they were, but the branch is not, and \
                 the cherry-pick still shows as in progress. Try again to finish. {}",
                held.what(),
                held.advice()
            ),
        ),
        None => super::partial_error(
            "abort or skip the cherry-pick",
            format!(
                "The files are back as they were, but the cherry-pick still shows as in progress. Try again to finish. \
                 Cause: {}.",
                super::why(&error)
            ),
        ),
    };
    let unfinished = |error| with_notices(stopped(error), &went.notices);
    // ORIG_HEAD is where HEAD was, whether or not the branch moves
    let ids = super::format_of(repo)?;
    super::abort::reset_orig_head(repo.path(), run.head, ids, &mut run.hooks, run.cancel).map_err(unfinished)?;
    if target != run.head {
        RefTransaction::head_update(Some(run.head), target, &format!("refs/heads/{}", run.branch))
            .around(&mut run.hooks, run.cancel, || move_branch(repo, &run.branch, run.head, target, &run.who, &message))
            .map_err(unfinished)?;
        run.head = target;
    } else {
        let lock = super::head::HeadLock::take(repo, OP).map_err(unfinished)?;
        lock.append_log(&LogEntry { old: target, new: target, who: &run.who, message: &message });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;

    /// A repository with a reftable is not opened yet, so only the question itself is asked here: is a pick in progress?
    #[test]
    fn a_stopped_pick_is_seen_in_a_reference_table_and_a_damaged_table_is_no_answer() {
        let root = std::env::temp_dir().join(format!("simplegit-pick-table-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| common::run(&root, args);
        run(&["init", "--quiet", "--initial-branch=main", "--ref-format=reftable"]);
        let commit = |text: &str| {
            std::fs::write(root.join("a"), text).unwrap();
            run(&["add", "a"]);
            run(&["-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "--quiet", "-m", text]);
        };
        commit("base");
        run(&["switch", "--quiet", "-c", "side"]);
        commit("one");
        commit("two");
        run(&["switch", "--quiet", "main"]);
        commit("main");
        let git_dir = root.join(".git");
        assert!(!stopped_on_pick(&git_dir).unwrap(), "nothing yet");
        let output = common::command().current_dir(&root).args(["cherry-pick", "side~1", "side"]).output().unwrap();
        assert!(!output.status.success(), "it must stop");
        assert!(!git_dir.join("CHERRY_PICK_HEAD").exists(), "it is in the table");
        assert!(stopped_on_pick(&git_dir).unwrap(), "a pick is in progress");

        for entry in std::fs::read_dir(git_dir.join("reftable")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "ref") {
                std::fs::write(&path, "no table\n").unwrap();
            }
        }
        let error = stopped_on_pick(&git_dir).expect_err("no answer").to_string();
        assert!(error.contains("CHERRY_PICK_HEAD cannot be read"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
