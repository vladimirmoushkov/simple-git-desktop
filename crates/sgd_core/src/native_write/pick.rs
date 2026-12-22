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

use super::checkout_guards::{self, Change};
use super::commit::{Cleanup, CommitRequest, cleaned, complete_line, git_path};
use super::guards;
use super::head::LogEntry;
use super::hooks::{HookSet, Strength};
use super::identity::{self, Ident, Role};
use super::index_txn::Settings;
use super::integrate::{
    MERGE_WORDING, land, land_changes, move_branch, refuse_unreproduced_hooks, said_with, staged_paths, worked_tree,
    write_state_file,
};
use super::merge_compute::{MergedEntry, compute_with_base};
use super::merge_state::{self, Labels};
use super::refs::{HeadState, subject};
use super::worktree_guard;
use super::worktree_writer::GITLINK;
use crate::cherry_pick::read_sequencer_files;
use crate::model::{CherryPickOptions, CherryPickResult, CherryPickStop, RepositoryLocation};
use crate::process::{git_error, unsupported_error};
use crate::progress::Progress;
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
        let (branch, head) = match HeadState::read(&repo)? {
            HeadState::Branch { name, target: Some(tip) } => (name, tip),
            _ => {
                return Err(unsupported_error(
                    OP.to_string(),
                    "HEAD is detached or the branch has no commit yet, which is not done here yet; nothing was changed"
                        .to_string(),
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
            comment,
            advice,
            created: Vec::new(),
            notices: Vec::new(),
            progress,
            cancel,
        })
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
                    format!("{picked} is a root commit, which is not picked here yet; nothing was changed"),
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
                    "--no-commit over staged changes is not done here yet; nothing was changed".to_string(),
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
                "a conflict with --no-commit is not done here yet; nothing was changed".to_string(),
            ));
        }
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
            write_state_file(&git_dir, "CHERRY_PICK_HEAD", format!("{picked}\n").as_bytes())?;
            write_state_file(&git_dir, "MERGE_MSG", message.as_bytes())?;
            write_state_file(&git_dir, "AUTO_MERGE", format!("{}\n", worked.tree).as_bytes())?;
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
        let author = super::commit::picked_author(&commit, OP)?;
        drop(commit);
        // while it is committed the pick shows as in progress, to the hooks too; a hook that refuses leaves it so
        write_state_file(&git_dir, "CHERRY_PICK_HEAD", format!("{picked}\n").as_bytes())?;
        write_state_file(&git_dir, "MERGE_MSG", message.as_bytes())?;
        match self.commit_pick(&author, &message, worked.tree) {
            Ok(()) => {
                let _ = std::fs::remove_file(git_dir.join("CHERRY_PICK_HEAD"));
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
                    if sequenced && (after_commit || (dropped_first && !own)) {
                        let _ = write_sequencer(&self.repo, original_head, &todo[at..], self.record_origin, self.head);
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
                    write_sequencer(&self.repo, original_head, &todo[at..], self.record_origin, self.head)?;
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
    let (verb, what) = if held.lock.contains(" and ") { ("exist", "those files") } else { ("exists", "that file") };
    Some(format!(
        "Another program is using this repository ({} {verb}), so the next pick did not go ahead.{TAIL} To pick it, \
         abort and start again in a moment. If no Git program is running, remove {what}.",
        held.lock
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
fn write_sequencer(repo: &Repository, original: Oid, todo: &[Oid], record_origin: bool, current: Oid) -> Result<()> {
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
    if record_origin {
        write("opts", "[options]\n\trecord-origin = true\n")?;
    }
    Ok(())
}

fn clear_pick_state(git_dir: &Path) {
    for name in ["CHERRY_PICK_HEAD", "MERGE_MSG", "MERGE_MODE", "MERGE_HEAD", "AUTO_MERGE"] {
        let _ = std::fs::remove_file(git_dir.join(name));
    }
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
    let mut run = Run::open(git, location, options, progress, cancel)?;
    let mut picked: Vec<Oid> = Vec::new();
    for text in commits {
        let id = Oid::from_str(text).map_err(|e| super::fatal(&e))?;
        let commit = run.repo.find_commit(id).map_err(|_| git_error(format!("fatal: bad object {text}"), 128))?;
        picked.push(commit.id());
    }
    if run.no_commit && picked.len() > 1 {
        return Err(unsupported_error(
            OP.to_string(),
            "--no-commit with several commits is not done here yet; nothing was changed".to_string(),
        ));
    }
    if picked.len() > 1 && picked.iter().any(|id| run.repo.find_commit(*id).is_ok_and(|c| c.parent_count() > 1)) {
        return Err(unsupported_error(
            OP.to_string(),
            "a merge commit among several is not done here yet; nothing was changed".to_string(),
        ));
    }
    if picked.len() > 1 && picked.iter().any(|id| run.repo.find_commit(*id).is_ok_and(|c| c.parent_count() == 0)) {
        // Git picks it; here it is declined before anything is picked, so that nothing is left half done
        return Err(unsupported_error(
            OP.to_string(),
            "a root commit among several is not done here yet; nothing was changed".to_string(),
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

fn step(
    git: &Git,
    location: &RepositoryLocation,
    skip: bool,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<CherryPickResult> {
    cancel.check()?;
    let git_dir = location.git_directory.clone();
    let Some(files) = read_sequencer_files(&git_dir) else {
        return Err(git_error("No cherry-pick is in progress.", -1));
    };
    let record_origin = files
        .options
        .get("record-origin")
        .is_some_and(|value| matches!(value.trim().to_lowercase().as_str(), "true" | "yes" | "on" | "1"));
    let options = CherryPickOptions { record_origin, no_commit: false, mainline: None };
    let mut run = Run::open(git, location, &options, progress, cancel)?;
    let sequenced = git_dir.join("sequencer").join("todo").is_file();
    let before = run.head;
    let original = files.head.as_deref().and_then(|h| Oid::from_str(h).ok());
    let stopped_on_pick = git_dir.join("CHERRY_PICK_HEAD").is_file();
    // Git's sequencer takes only `pick` lines in a cherry-pick's todo: a hand-edited list with a blank, white-space or
    // comment line is refused the way it words a todo of another kind. Continue stops before it commits; Skip first
    // does its `reset --merge` (below), then stops. `sequencer/` stays.
    let bad_todo = std::fs::read(git_dir.join("sequencer").join("todo")).is_ok_and(|bytes| {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let text = text.strip_suffix('\n').unwrap_or(&text);
        !text.is_empty() && text.split('\n').any(|line| line.trim().is_empty() || line.starts_with('#'))
    });
    let bad_todo_error = || git_error("error: cannot cherry-pick during a revert.\nfatal: cherry-pick failed", 128);
    if bad_todo && !skip {
        return Err(bad_todo_error());
    }
    let mut remaining: Vec<Oid> = files
        .todo
        .iter()
        .filter_map(|step| run.repo.revparse_single(&step.id).ok().map(|object| object.id()))
        .collect();
    // a pick that was refused before it began leaves no pick head, but HEAD where the sequence left it and the item
    // first in the list: skipping it is a `reset --merge` to HEAD, and the item goes (below)
    let refused_pick = skip && !stopped_on_pick && sequenced && sequencer_is_at_head(&git_dir, run.head);
    if stopped_on_pick || refused_pick {
        if skip {
            reset_merge(&mut run, before).map_err(|error| {
                if error.downcast_ref::<crate::Unsupported>().is_some()
                    || super::partial_write(&error).is_some()
                    || super::lock_held(&error).is_some()
                {
                    return error;
                }
                git_error(
                    format!(
                        "{}\nerror: failed to skip the commit\nfatal: cherry-pick failed",
                        error.to_string().trim_end()
                    ),
                    128,
                )
            })?;
            clear_pick_files(&git_dir);
            let _ = std::fs::remove_file(git_dir.join("AUTO_MERGE"));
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
        run.run_picks(start, &remaining, true, stopped_on_pick || !run.created.is_empty(), dropped)?
    };
    if matches!(outcome, Outcome::Done) {
        let _ = std::fs::remove_dir_all(git_dir.join("sequencer"));
    }
    let created = created_since(&run.repo, Some(start), run.head);
    let summary = run.summary();
    run.result(outcome, created, summary)
}

/// Whether `sequencer/abort-safety` names `head`: nothing was committed since the sequence last did.
fn sequencer_is_at_head(git_dir: &Path, head: Oid) -> bool {
    std::fs::read_to_string(git_dir.join("sequencer").join("abort-safety"))
        .ok()
        .and_then(|text| Oid::from_str(text.trim()).ok())
        == Some(head)
}

fn clear_pick_files(git_dir: &Path) {
    for name in ["CHERRY_PICK_HEAD", "MERGE_MSG", "MERGE_MODE", "MERGE_HEAD"] {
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
    let Some(files) = read_sequencer_files(&git_dir) else {
        return Err(git_error("error: no cherry-pick or revert in progress\nfatal: cherry-pick failed", 128));
    };
    let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
    let mut run = Run::open(git, location, &options, progress, cancel)?;
    let sequenced = git_dir.join("sequencer").join("todo").is_file();
    let target = if sequenced {
        let Some(original) = files.head.as_deref().and_then(|h| Oid::from_str(h).ok()) else {
            return Err(unsupported_error(
                OP.to_string(),
                "sequencer/head does not name a commit, which is not handled here; nothing was changed".to_string(),
            ));
        };
        // Git stops, with the sequence kept, when the file is there and says nothing it can use
        let safety = git_dir.join("sequencer").join("abort-safety");
        let shown = safety.display().to_string().replace('\\', "/");
        let safe = match std::fs::read(&safety) {
            Ok(bytes) => {
                let id = std::str::from_utf8(&bytes).ok().and_then(|text| Oid::from_str(text.trim()).ok());
                Some(id.ok_or_else(|| git_error(format!("fatal: could not parse {shown}"), 128))?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(git_error(
                    format!("fatal: could not read '{shown}': {}", super::path_removal::reason(&error)),
                    128,
                ));
            }
        };
        if safe != Some(run.head) {
            // Git warns ("You seem to have moved HEAD. Not rewinding, check your HEAD!"), leaves the files and HEAD
            // alone, removes the sequencer folder and succeeds: the pick is over, whatever the person committed stays
            let _ = std::fs::remove_dir_all(git_dir.join("sequencer"));
            return Ok(vec![crate::cherry_pick::HEAD_MOVED.to_string()]);
        }
        original
    } else {
        run.head
    };
    // a sequence ends with Git's `fatal: cherry-pick failed` when it cannot go back; a single pick's abort has no such line
    reset_merge(&mut run, target).map_err(|error| if sequenced { pick_failed(error) } else { error })?;
    clear_pick_state(&git_dir);
    Ok(run.notices)
}

/// The paths a refused move names, each with the words of Git's plumbing for it (`reset --merge`'s
/// `Untracked working tree file ... would be overwritten by merge.`, `Updating ... would lose untracked files in it`
/// or `Entry ... not uptodate. Cannot merge.`), as `(path, line)`.
fn blockers(error: &anyhow::Error) -> Vec<(String, String)> {
    let mut lines: Vec<(String, String)> = Vec::new();
    let mut kind = 0;
    for line in error.to_string().lines() {
        if line.starts_with("error: ") {
            kind = if line.contains("untracked working tree files would be overwritten") {
                1
            } else if line.contains("directories would lose untracked files") {
                2
            } else {
                0
            };
        } else if let Some(path) = line.strip_prefix('\t') {
            let said = match kind {
                1 => format!("error: Untracked working tree file '{path}' would be overwritten by merge."),
                2 => format!("error: Updating '{path}' would lose untracked files in it"),
                _ => format!("error: Entry '{path}' not uptodate. Cannot merge."),
            };
            lines.push((path.to_string(), said));
        }
    }
    lines
}

/// Whether what is at `path` in the working folder is of the kind `mode` says: a file, executable or not, or a link.
/// What the folder cannot hold (`core.fileMode` or `core.symlinks` is off) is not asked.
fn is_of_mode(repo: &Repository, workdir: &Path, path: &str, mode: u32) -> bool {
    let settings = Settings::read(repo);
    let Ok(meta) = std::fs::symlink_metadata(workdir.join(path)) else { return false };
    if mode == 0o120000 && settings.symlinks {
        return meta.file_type().is_symlink();
    }
    #[cfg(unix)]
    if meta.is_file() && mode != 0o120000 && settings.filemode {
        use std::os::unix::fs::PermissionsExt;
        return (mode & 0o100 != 0) == (meta.permissions().mode() & 0o100 != 0);
    }
    meta.is_file()
}

/// The submodules that `changes` takes away while their folder holds something. Git takes the entry out of the index,
/// cannot remove the folder, warns, and goes on; the folder with its work stays.
fn submodules_left(workdir: &Path, changes: &[Change]) -> Vec<String> {
    let is_left = |change: &&Change| {
        let folder = workdir.join(&change.path);
        change.old.is_some_and(|(_, mode)| mode == GITLINK)
            && change.new.is_none()
            && std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir())
            && std::fs::read_dir(&folder).map_or(true, |mut entries| entries.next().is_some())
    };
    changes.iter().filter(is_left).map(|change| change.path.clone()).collect()
}

/// `git reset --merge <target>`: HEAD's branch moves to `target`, the index is `target`'s, and the files of the paths the
/// index differed on go back to `target`'s: an unmerged path whatever its working file holds, a staged one only if the
/// working file is still what the index has (otherwise Git refuses before it writes anything, and so does this).
/// A file that an earlier try, stopped before it saved the index, already brought to `target` is done (Git refuses there).
/// Unstaged changes stay, and so does what a submodule's folder holds. The reflog names `target` as Git's
/// `reset --merge <id>` does, and ORIG_HEAD is the old HEAD.
fn reset_merge(run: &mut Run<'_>, target: Oid) -> Result<()> {
    let repo = &run.repo;
    let label = target.to_string();
    let target_commit = repo.find_commit(target).map_err(|e| super::fatal(&e))?;
    let target_tree = target_commit.tree().map_err(|e| super::fatal(&e))?;
    let mut index = repo.index().map_err(|e| super::fatal(&e))?;
    index.read(true).map_err(|e| super::fatal(&e))?;
    let mut unmerged: Vec<String> = index
        .iter()
        .filter(|entry| (entry.flags >> 12) & 3 != 0)
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
        .collect();
    unmerged.sort();
    unmerged.dedup();
    // the index as the move sees it: an unmerged path is an ordinary entry holding what the working folder has (the
    // person's half-done resolution included), so the target's version replaces it, or it goes when the target has
    // none; nothing is deleted before the proof of the whole move and the index lock
    let workdir = repo.workdir().map(Path::to_path_buf).unwrap_or_default();
    let mut settled = repo.index().map_err(|e| super::fatal(&e))?;
    settled.read(true).map_err(|e| super::fatal(&e))?;
    super::integrate::adopt_working_files(&mut settled, &workdir, &unmerged);
    let settled_tree = settled.write_tree_to(repo).map_err(|e| super::fatal(&e))?;
    let from = repo.find_tree(settled_tree).map_err(|e| super::fatal(&e))?;
    let mut all: Vec<Change> = checkout_guards::changes_for(repo, Some(&from), &target_tree, OP)?;
    drop(from);
    // such a submodule is only taken out of the index: a path that is settled and has no file there is just that
    let left = submodules_left(&workdir, &all);
    if !left.is_empty() {
        all.retain(|change| !left.contains(&change.path));
        super::integrate::adopt_working_files(&mut settled, &workdir, &left);
    }
    // what Git refuses first: a staged path whose working file is not what the index has (a file that is not there
    // is accepted, as Git's `verify_uptodate` does, so an Abort that stopped halfway can be run again)
    let ordinary: Vec<&str> =
        all.iter().filter(|change| !unmerged.contains(&change.path)).map(|change| change.path.as_str()).collect();
    if !ordinary.is_empty() {
        let mut options = git2::DiffOptions::new();
        options.disable_pathspec_match(true);
        for path in &ordinary {
            options.pathspec(path).map_err(|e| super::fatal(&e))?;
        }
        let diff = repo.diff_index_to_workdir(Some(&index), Some(&mut options)).map_err(|e| super::fatal(&e))?;
        // (a submodule may be at any commit: Git does not look)
        let dirty: Vec<String> = diff
            .deltas()
            .filter(|d| d.status() != git2::Delta::Deleted && d.old_file().mode() != git2::FileMode::Commit)
            .filter_map(|d| d.new_file().path().map(|p| p.to_string_lossy().into_owned()))
            .collect();
        if !dirty.is_empty() {
            let request = worktree_guard::MoveRequest {
                git: run.git,
                location: run.location,
                operation: OP,
                wording: MERGE_WORDING,
                changes: &all,
            };
            // The proof takes a changed file as done when an earlier try recorded that it wrote it and it holds the
            // target's bytes. It does not look at what kind of file it is, so that is asked here. A proof that ends
            // before it judged the files says nothing about them.
            let (judged, mut blocking) = match worktree_guard::prove_move(&request, repo, &settled) {
                Ok(_) => (true, Vec::new()),
                Err(error) => {
                    let blocking = blockers(&error);
                    (!blocking.is_empty(), blocking)
                }
            };
            let is_done = |path: &String| {
                judged
                    && !blocking.iter().any(|(blocked, _)| blocked == path)
                    && all
                        .iter()
                        .find(|change| change.path == *path)
                        .and_then(|change| change.new)
                        .is_some_and(|(_, mode)| is_of_mode(repo, &workdir, path, mode))
            };
            let changed: Vec<&String> = dirty.iter().filter(|path| !is_done(path)).collect();
            if !changed.is_empty() {
                // Git stops at the first path in path order that blocks, whatever the reason: an untracked file in the
                // way can sort before the changed one (the proof is read-only)
                let lines = changed
                    .iter()
                    .map(|path| (path.to_string(), format!("error: Entry '{path}' not uptodate. Cannot merge.")));
                let lines: Vec<(String, String)> = lines.collect();
                blocking.extend(lines);
                let said = blocking.into_iter().min().map(|(_, said)| said).unwrap_or_default();
                return Err(git_error(
                    format!("{said}\nfatal: Could not reset index file to revision '{label}'."),
                    128,
                ));
            }
        }
    }
    let mut adopted = unmerged.clone();
    adopted.extend(left.iter().cloned());
    let landed = land_changes(
        run.git,
        run.location,
        repo,
        &all,
        &adopted,
        &[],
        None,
        OP,
        MERGE_WORDING,
        run.progress,
        run.cancel,
    )
    .map_err(|error| {
        if error.downcast_ref::<crate::Unsupported>().is_some()
            || super::partial_write(&error).is_some()
            || super::lock_held(&error).is_some()
        {
            return error;
        }
        // Git's plumbing stops at the first path, in path order, that blocks the move, and names only that one
        match blockers(&error).into_iter().min() {
            Some((_, said)) => {
                git_error(format!("{said}\nfatal: Could not reset index file to revision '{label}'."), 128)
            }
            None => error,
        }
    })?;
    run.notices.extend(landed.notices);
    run.notices
        .extend(left.iter().map(|path| format!("{path} was left in place: it is a submodule, and it holds files")));
    if landed.rewritten || !unmerged.is_empty() {
        let _ = run.hooks.run("post-index-change", &["1".into(), "0".into()], None, &[], Strength::Reports, run.cancel);
    }
    // ORIG_HEAD is where HEAD was, whether or not the branch moves
    write_state_file(repo.path(), "ORIG_HEAD", format!("{}\n", run.head).as_bytes())?;
    let message = format!("reset: moving to {label}");
    if target != run.head {
        move_branch(repo, &run.branch, run.head, target, &run.who, &message)?;
        run.head = target;
    } else {
        let lock = super::head::HeadLock::take(repo, OP)?;
        lock.append_log(&LogEntry { old: target, new: target, who: &run.who, message: &message });
    }
    Ok(())
}
