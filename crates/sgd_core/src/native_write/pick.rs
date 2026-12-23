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

use super::abort::{GoBack, go_back, with_advice};
use super::commit::{Cleanup, CommitRequest, cleaned, complete_line, git_path};
use super::guards;
use super::head::LogEntry;
use super::hooks::{HookSet, Strength};
use super::identity::{self, Ident, Role};
use super::integrate::{
    MERGE_WORDING, land, move_branch, refuse_unreproduced_hooks, said_with, staged_paths, worked_tree, write_state_file,
};
use super::merge_compute::{MergedEntry, compute_with_base};
use super::merge_state::{self, Labels};
use super::refs::{HeadState, subject};
use crate::model::{CherryPickOptions, CherryPickResult, CherryPickStop, RepositoryLocation};
use crate::parse::is_object_id;
use crate::process::{git_error, unsupported_error};
use crate::progress::Progress;
use crate::ref_store::{Pseudo, pseudo_bytes, remove_pseudo, set_pseudo};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::Path;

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

struct Run<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
    repo: Repository,
    hooks: HookSet,
    branch: String,
    head: Oid,
    who: Ident,
    record_origin: bool,
    mainline: Option<u32>,
    no_commit: bool,
    /// Continue or Skip: the sequence is there already.
    continued: bool,
    comment: u8,
    advice: bool,
    created: Vec<Oid>,
    /// The files that could not be handled and were left as they are (Git prints a warning for each).
    notices: Vec<String>,
    progress: Option<&'a dyn Fn(Progress)>,
    cancel: &'a Cancel,
}

impl<'a> Run<'a> {
    fn open(
        git: &'a Git,
        location: &'a RepositoryLocation,
        options: &CherryPickOptions,
        progress: Option<&'a dyn Fn(Progress)>,
        cancel: &'a Cancel,
    ) -> Result<Run<'a>> {
        let repo = super::open_for_write(git, location, OP)?;
        guards::refuse_sparse_checkout(&repo, OP)?;
        // (each reason says that nothing was changed: this comes before the first write)
        let (branch, head) = match HeadState::read(&repo)? {
            HeadState::Branch { name, target: Some(tip) } => (name, tip),
            _ => {
                return Err(unsupported_error(
                    OP.to_string(),
                    "it needs a branch that is checked out and has a commit; nothing was changed".to_string(),
                ));
            }
        };
        merge_state::refuse_unreproduced_settings(&repo, OP, Some(&branch))?;
        let config = repo.config()?;
        guards::refuse_valueless(&config, OP, &["commit.cleanup", "advice.mergeconflict"])?;
        let advice = config.get_bool("advice.mergeConflict").unwrap_or(true);
        let who = identity::reflog_committer(git, &config, None)?;
        drop(config);
        let mut hooks = HookSet::locate(git, &repo, OP)?;
        refuse_unreproduced_hooks(&mut hooks, OP)?;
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
            continued: false,
            comment,
            advice,
            created: Vec::new(),
            notices: Vec::new(),
            progress,
            cancel,
        })
    }

    fn options_to_write(&self) -> Option<bool> {
        (!self.continued).then_some(self.record_origin)
    }

    fn head_tree(&self) -> Result<Oid> {
        Ok(self.repo.find_commit(self.head).map_err(|e| super::fatal(&e))?.tree_id())
    }

    /// Picks one commit onto HEAD.
    fn pick_step(&mut self, picked: Oid) -> Result<Step> {
        self.cancel.check()?;
        let commit = self.repo.find_commit(picked).map_err(|e| super::fatal(&e))?;
        let failed = |text: String| git_error(format!("{text}\nfatal: cherry-pick failed"), 128);
        let parent = match (commit.parent_count(), self.mainline) {
            (0, _) => {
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
        let head_tree = self.head_tree()?;
        let staged = staged_paths(&self.repo, head_tree)?;
        if !staged.is_empty() {
            if self.no_commit {
                return Err(unsupported_error(
                    OP.to_string(),
                    "there are staged changes, and the commit's changes would be mixed with them; nothing was changed. \
                     Commit or unstage them first"
                        .to_string(),
                ));
            }
            return Err(failed(
                "error: your local changes would be overwritten by cherry-pick.\nhint: commit your changes or stash \
                 them to proceed."
                    .to_string(),
            ));
        }
        let computed = match compute_with_base(&self.repo, parent, self.head, picked)? {
            Ok(computed) => computed,
            Err(refusal) => return Err(unsupported_error(OP.to_string(), refusal.to_string())),
        };
        let short = short_id(&self.repo, picked);
        let labels = Labels::for_pick(&commit, 7);
        let style = merge_state::conflict_style(&self.repo);
        let worked = worked_tree(&self.repo, &computed, &labels, style, OP)?;
        if !computed.is_clean() && self.no_commit {
            return Err(unsupported_error(
                OP.to_string(),
                "it conflicts with your branch, and without committing there is no cherry-pick in progress in which to \
                 resolve that; nothing was changed. Cherry-pick it with committing instead"
                    .to_string(),
            ));
        }
        // what the commit will need and may be refused for: asked before the files are written
        let author = if computed.is_clean() && !self.no_commit && worked.tree != head_tree {
            Some(super::commit::picked_author(&commit, OP)?)
        } else {
            None
        };
        let stages: Vec<&MergedEntry> = computed.entries.iter().filter(|e| e.stage != 0).collect();
        let message =
            merge_state::cherry_pick_message(&original, &picked.to_string(), self.record_origin, self.comment);
        let landed = land(
            self.git,
            self.location,
            &self.repo,
            head_tree,
            worked.tree,
            &stages,
            Some(worked.tree),
            OP,
            MERGE_WORDING,
            self.progress,
            self.cancel,
        )
        .map_err(pick_failed)?;
        self.notices.extend(landed.notices);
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
        if !computed.is_clean() {
            let with_hint = merge_state::conflicts_hint(&message, &worked.conflicted, self.comment);
            merge_state::write_pick_stop(&self.repo, picked, &with_hint, Some(worked.tree))?;
            // Git's standard error (the error line and the hints), then its standard output (what the merge reported)
            let mut text = format!("error: could not apply {short}... {subject_line}");
            if self.advice {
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
            write_state_file(&git_dir, "MERGE_MSG", message.as_bytes())?;
            return Ok(Step::Applied);
        }
        if worked.tree == head_tree {
            // nothing left to commit: Git stops, as it does after a resolution that leaves nothing
            set_pseudo(&git_dir, Pseudo::CherryPickHead, picked)?;
            write_state_file(&git_dir, "MERGE_MSG", message.as_bytes())?;
            set_pseudo(&git_dir, Pseudo::AutoMerge, worked.tree)?;
            // Git's attempt to commit it showed the message in COMMIT_EDITMSG
            write_state_file(&git_dir, "COMMIT_EDITMSG", message.as_bytes())?;
            let text = format!(
                "The previous cherry-pick is now empty, possibly due to conflict resolution.\nIf you wish to commit it \
                 anyway, use:\n    git commit --allow-empty\nOtherwise, please use 'git cherry-pick --skip'\n\
                 On branch {}\nYou are currently cherry-picking commit {short}.\n  (all conflicts fixed: run \"git \
                 cherry-pick --continue\")\n  (use \"git cherry-pick --skip\" to skip this patch)\n  (use \"git \
                 cherry-pick --abort\" to cancel the cherry-pick operation)\n\nnothing to commit, working tree clean",
                self.branch
            );
            return Ok(Step::Stopped { kind: CherryPickStop::Empty, paths: Vec::new(), message: text });
        }
        drop(commit);
        // while it is committed the pick shows as in progress, to the hooks too; a hook that refuses leaves it so
        set_pseudo(&git_dir, Pseudo::CherryPickHead, picked)?;
        write_state_file(&git_dir, "MERGE_MSG", message.as_bytes())?;
        match self.commit_pick(&author.expect("read above for a pick that commits"), &message, worked.tree) {
            Ok(()) => {
                remove_pseudo(&git_dir, Pseudo::CherryPickHead);
                let _ = std::fs::remove_file(git_dir.join("MERGE_MSG"));
                Ok(Step::Committed)
            }
            Err(error) => match super::hooks::hook_failed(&error) {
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
                None if crate::is_cancelled(&error) => Ok(Step::Stopped {
                    kind: CherryPickStop::Other,
                    paths: Vec::new(),
                    message:
                        "It was cancelled. The picked changes are in the files and staged, but not committed. The \
                              cherry-pick is in progress: Continue commits them, and Abort goes back."
                            .to_string(),
                }),
                None => Err(error),
            },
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
            cleaned(&self.repo, &complete_line(&super::commit::text_as_recorded(&raw)), Cleanup::Whitespace)?
        } else {
            message.to_string()
        };
        if text.trim().is_empty() {
            return Err(git_error("Aborting commit due to empty commit message.", 1));
        }
        let config = self.repo.config()?;
        let committer = identity::signature(
            self.git,
            Role::Committer,
            &identity::resolve(self.git, &config, None, Role::Committer)?,
        )?;
        drop(config);
        let tree = self.repo.find_tree(tree_id).map_err(|e| super::fatal(&e))?;
        let parent = self.repo.find_commit(self.head).map_err(|e| super::fatal(&e))?;
        let new_id =
            self.repo.commit(None, author, &committer, &text, &tree, &[&parent]).map_err(|e| super::fatal(&e))?;
        let reflog = format!("cherry-pick: {}", subject(&text));
        move_branch(&self.repo, &self.branch, self.head, new_id, &self.who, &reflog)?;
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
            let step = match self.pick_step(*id) {
                Ok(step) => step,
                Err(error) => {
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
                        if let Some(message) = stopped_after_commit(&error) {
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
fn stopped_after_commit(error: &anyhow::Error) -> Option<String> {
    const TAIL: &str = " The commits before it are picked and the cherry-pick is in progress. Continue goes on with the \
                        rest without this one, and Abort goes back to where the picking began.";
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
        return Some(format!("Simple Git Desktop can't {} yet: {reason}.{TAIL}", unsupported.operation));
    }
    let held = super::lock_held(error)?;
    Some(format!(
        "Another program is using this repository ({}), so the next pick did not go ahead.{TAIL} To pick it, \
         abort and start again in a moment. {}",
        held.what(),
        held.advice()
    ))
}

/// Git's words for a pick that was refused, with its last line.
fn pick_failed(error: anyhow::Error) -> anyhow::Error {
    if error.downcast_ref::<crate::Unsupported>().is_some()
        || super::partial_write(&error).is_some()
        || super::lock_held(&error).is_some()
    {
        return error;
    }
    git_error(format!("{}\nfatal: cherry-pick failed", error.to_string().trim_end()), 128)
}

/// `sequencer/head`, `todo`, `opts` and `abort-safety` for the commits still to pick (the one that stopped first).
/// `options`: `-x` or not, to be written; `None`: a sequence that goes on keeps the options it has.
fn write_sequencer(repo: &Repository, original: Oid, todo: &[Oid], options: Option<bool>, current: Oid) -> Result<()> {
    let folder = repo.path().join("sequencer");
    std::fs::create_dir_all(&folder)
        .map_err(|e| git_error(format!("fatal: could not create the sequencer folder: {e}"), 128))?;
    let mut lines = String::new();
    for id in todo {
        let commit = repo.find_commit(*id).map_err(|e| super::fatal(&e))?;
        lines.push_str(&format!("pick {} {}\n", short_id(repo, *id), summary_of(&commit)));
    }
    let write = |name: &str, text: &str| {
        std::fs::write(folder.join(name), text)
            .map_err(|e| git_error(format!("fatal: could not write sequencer/{name}: {e}"), 128))
    };
    write("head", &format!("{original}\n"))?;
    write("todo", &lines)?;
    write("abort-safety", &format!("{current}\n"))?;
    match options {
        Some(true) => write("opts", "[options]\n\trecord-origin = true\n")?,
        // (one that is there is from another sequence)
        Some(false) => {
            let _ = std::fs::remove_file(folder.join("opts"));
        }
        None => {}
    }
    Ok(())
}

fn clear_pick_state(git_dir: &Path) {
    clear_pick_files(git_dir);
    remove_pseudo(git_dir, Pseudo::AutoMerge);
    let _ = std::fs::remove_dir_all(git_dir.join("sequencer"));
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

/// `git cherry-pick [-x] [-m n] [--no-commit] <commits...>` with HEAD on a branch.
pub fn cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    commits: &[String],
    options: &CherryPickOptions,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CherryPickResult> {
    cancel.check()?;
    let mut run = super::declined::before_any_change(Run::open(git, location, options, progress, cancel))?;
    let mut picked: Vec<Oid> = Vec::new();
    for text in commits {
        let id = Oid::from_str(text).map_err(|e| super::fatal(&e))?;
        let commit = run.repo.find_commit(id).map_err(|_| git_error(format!("fatal: bad object {text}"), 128))?;
        picked.push(commit.id());
    }
    if run.no_commit && picked.len() > 1 {
        return Err(unsupported_error(
            OP.to_string(),
            "several commits can't be picked at once without committing them; nothing was changed. Pick them one by one"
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
    if picked.len() > 1 && picked.iter().any(|id| run.repo.find_commit(*id).is_ok_and(|c| c.parent_count() == 0)) {
        // Git picks it; here it is declined before anything is picked, so that nothing is left half done
        return Err(unsupported_error(
            OP.to_string(),
            "one of them is the first commit of its history, so there is no commit before it to compare it with; nothing was \
             changed"
                .to_string(),
        ));
    }
    let original = run.head;
    let outcome = run.run_picks(original, &picked, picked.len() > 1, false, false)?;
    let summary = run.summary();
    let created = run.created_texts();
    run.result(outcome, created, summary)
}

// -------------------------------------------------------------------------------------------- continue and skip

/// `git cherry-pick --continue`.
pub fn continue_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CherryPickResult> {
    step(git, location, false, progress, cancel)
}

/// `git cherry-pick --skip`.
pub fn skip_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CherryPickResult> {
    step(git, location, true, progress, cancel)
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

/// `sequencer/opts`: what the cherry-pick was started with (sequencer.c, `save_opts`).
#[derive(Default)]
struct Started {
    record_origin: bool,
    mainline: Option<u32>,
    /// `--edit`: the commit of the resolved pick opens an editor too.
    edit: bool,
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
            "edit" => started.edit = is_on()?,
            "mainline" => {
                started.mainline = Some(value.parse().ok().filter(|parent| *parent > 0).ok_or_else(unusable)?);
            }
            // the merge that is made anyway
            "strategy" if value == "ort" => {}
            "strategy" | "strategy-option" => started.not_done.push(format!("--{name}={value}")),
            "gpg-sign" => started.not_done.push("--gpg-sign".to_string()),
            "default-msg-cleanup" => started.not_done.push(format!("--cleanup={value}")),
            "allow-rerere-auto" => {
                let no = if is_on()? { "" } else { "no-" };
                started.not_done.push(format!("--{no}rerere-autoupdate"));
            }
            "no-commit"
            | "signoff"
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

fn step(
    git: &Git,
    location: &RepositoryLocation,
    skip: bool,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CherryPickResult> {
    cancel.check()?;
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
    let options =
        CherryPickOptions { record_origin: started.record_origin, no_commit: false, mainline: started.mainline };
    let mut run = super::declined::before_any_change(Run::open(git, location, &options, progress, cancel))?;
    run.continued = true;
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
    let mut not_done = if remaining.len() > 1 { started.not_done } else { Vec::new() };
    if started.edit && (!skip || remaining.len() > 1) {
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
    // a pick that was refused before it began leaves no pick head, but HEAD where the sequence left it and the item
    // first in the list: skipping it is a `reset --merge` to HEAD, and the item goes (below)
    let refused_pick = skip && !stopped_on_pick && sequenced && sequencer_is_at_head(&git_dir, run.head)?;
    if stopped_on_pick || refused_pick {
        if skip {
            reset_merge(&mut run, before).map_err(|error| {
                if error.downcast_ref::<crate::Unsupported>().is_some()
                    || super::partial_write(&error).is_some()
                    || super::lock_held(&error).is_some()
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
            clear_pick_files(&git_dir);
            remove_pseudo(&git_dir, Pseudo::AutoMerge);
            if bad_todo {
                // the command-line engine reports this one as a stop (the skip itself was done)
                let message = "error: cannot cherry-pick during a revert.\nfatal: cherry-pick failed".to_string();
                let outcome = Outcome::Stopped { kind: CherryPickStop::Other, paths: Vec::new(), message };
                return run.result(outcome, Vec::new(), String::new());
            }
        } else {
            // the commit of the resolved pick: Git runs `git commit`, so the engine's own commit is the answer
            let committed = super::commit::commit(git, location, &CommitRequest::default(), cancel);
            let outcome = committed?;
            if let Ok(id) = Oid::from_str(&outcome.id) {
                run.head = id;
                run.created.push(id);
            }
            clear_pick_files(&git_dir);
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
        // the person committed the pick themselves; what is staged now must be nothing
        let head_tree = run.head_tree()?;
        if !staged_paths(&run.repo, head_tree)?.is_empty() {
            return Err(git_error(
                "error: your local changes would be overwritten by cherry-pick.\nhint: commit your changes or stash \
                 them to proceed.\nfatal: cherry-pick failed",
                128,
            ));
        }
    }
    // the item that stopped is the first of the todo; it is done (committed or skipped)
    let dropped = sequenced && !remaining.is_empty();
    if dropped {
        remaining.remove(0);
    }
    let start = original.unwrap_or(before);
    let outcome = if remaining.is_empty() {
        Outcome::Done
    } else {
        run.run_picks(start, &remaining, true, stopped_on_pick || unnamed || !run.created.is_empty(), dropped)?
    };
    if matches!(outcome, Outcome::Done) {
        let _ = std::fs::remove_dir_all(git_dir.join("sequencer"));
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
    let id = bytes.as_deref().and_then(|bytes| Oid::from_str(std::str::from_utf8(bytes).ok()?.trim()).ok());
    id.filter(|id| repo.find_commit(*id).is_ok())
        .ok_or_else(|| no_way_back(git_dir, &without_way_out(&damaged(FILE, "names no commit of this repository"))))
}

/// Whether `sequencer/abort-safety` names `head`: nothing was committed since the sequence last did.
fn sequencer_is_at_head(git_dir: &Path, head: Oid) -> Result<bool> {
    let Some(bytes) = state_bytes(git_dir, "sequencer/abort-safety")? else { return Ok(false) };
    Ok(std::str::from_utf8(&bytes).ok().and_then(|text| Oid::from_str(text.trim()).ok()) == Some(head))
}

fn clear_pick_files(git_dir: &Path) {
    remove_pseudo(git_dir, Pseudo::CherryPickHead);
    // (a damaged one may be an empty folder: Git replaces that too)
    let _ = std::fs::remove_dir(git_dir.join(Pseudo::CherryPickHead.name()));
    for name in ["MERGE_MSG", "MERGE_MODE", "MERGE_HEAD"] {
        let _ = std::fs::remove_file(git_dir.join(name));
    }
}

// ------------------------------------------------------------------------------------------------------- abort

/// `git cherry-pick --abort`: back to where the sequence began (several commits) or to HEAD (one commit). Returns what Git
/// warns of: the files left as they are, or that nothing was taken back.
pub fn abort_cherry_pick(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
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
    let mut run = super::declined::before_any_change(Run::open(git, location, &options, progress, cancel))?;
    let target = if sequenced {
        let original = start_of_sequence(&run.repo, &git_dir)?;
        // Git stops, with the sequence kept, when the file is there and says nothing it can use
        let safety = git_dir.join("sequencer").join("abort-safety");
        let shown = safety.display().to_string().replace('\\', "/");
        let safe = match std::fs::read(&safety) {
            Ok(bytes) => {
                let id = std::str::from_utf8(&bytes).ok().and_then(|text| Oid::from_str(text.trim()).ok());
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
            let _ = std::fs::remove_dir_all(git_dir.join("sequencer"));
            if on_pick.is_err() {
                clear_pick_files(&git_dir);
            }
            return Ok(vec![crate::cherry_pick::HEAD_MOVED.to_string()]);
        }
        original
    } else {
        run.head
    };
    // a sequence ends with Git's `fatal: cherry-pick failed` when it cannot go back; a single pick's abort has no such line
    reset_merge(&mut run, target).map_err(|error| with_advice(if sequenced { pick_failed(error) } else { error }))?;
    clear_pick_state(&git_dir);
    Ok(run.notices)
}

/// `git reset --merge <target>` ([`super::abort::go_back`]), and HEAD's branch moves to `target`. The reflog names
/// `target` as Git's `reset --merge <id>` does, and ORIG_HEAD is the old HEAD.
fn reset_merge(run: &mut Run<'_>, target: Oid) -> Result<()> {
    let repo = &run.repo;
    let label = target.to_string();
    let how = GoBack {
        git: run.git,
        location: run.location,
        operation: OP,
        label: &label,
        target,
        progress: run.progress,
        cancel: run.cancel,
    };
    let went = go_back(&how, repo, &|| Ok(()))?;
    run.notices.extend(went.notices);
    if went.rewritten {
        let _ = run.hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, run.cancel);
    }
    // ORIG_HEAD is where HEAD was, whether or not the branch moves
    set_pseudo(repo.path(), Pseudo::OrigHead, run.head)?;
    let message = format!("reset: moving to {label}");
    let unfinished = |error: anyhow::Error| match super::lock_held(&error) {
        Some(held) => super::partial_error(
            "abort or skip the cherry-pick",
            format!(
                "Another program is using this repository ({}): the files are back as they were, but the branch is not, and \
                 the cherry-pick still shows as in progress. Try again to finish. {}",
                held.what(),
                held.advice()
            ),
        ),
        None => error,
    };
    if target != run.head {
        move_branch(repo, &run.branch, run.head, target, &run.who, &message).map_err(unfinished)?;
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
