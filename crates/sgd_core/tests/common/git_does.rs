//! What a person types, for the twin tests whose expected result is what Git leaves behind: each function runs the plain Git
//! commands that stand for one write of the engine, in the second copy of the repository, and answers as the engine does.
//! [`Writes`] is what a test can ask of both, so one call can stand on both sides.
//!
//! What the app refuses before Git would (another operation in progress, for example) is not here: no command of Git says
//! it.
#![allow(dead_code)]

use super::common::oracle;
use anyhow::Result;
use sgd_core::*;
use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;

/// The writes of the engine, with its own names and arguments.
pub trait Writes {
    /// The files of the status.
    fn rows(&self, at: &RepositoryLocation) -> Result<Vec<Change>>;
    fn stage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()>;
    fn unstage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()>;
    fn commit(
        &self,
        at: &RepositoryLocation,
        message: &str,
        identity: Option<&Identity>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()>;
    fn switch(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()>;
    fn create_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()>;
    fn delete_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()>;
    fn merge_branch(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
        source: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()>;
    fn undo_commit_with_placement(&self, at: &RepositoryLocation, branch: &str, head: &str)
    -> Result<UndoCommitResult>;
    fn squash_commits(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
        commits: &[String],
        message: &str,
        identity: Option<&Identity>,
    ) -> Result<()>;
    fn stashes(&self, at: &RepositoryLocation) -> Result<Vec<StashEntry>>;
    fn apply_lines(&self, at: &RepositoryLocation, request: &DiffRequest, pick: &LinePick) -> Result<()>;
    fn rename_branch(&self, at: &RepositoryLocation, old: &str, new: &str) -> Result<()>;
    fn continue_cherry_pick(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult>;
    fn skip_cherry_pick(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult>;
    fn abort_cherry_pick_noticing(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>>;
    fn add_submodule(
        &self,
        at: &RepositoryLocation,
        url: &str,
        path: &str,
        branch: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>>;
    fn stash(
        &self,
        at: &RepositoryLocation,
        message: Option<&str>,
        untracked: bool,
        cancel: &Cancel,
    ) -> Result<StashPushResult>;
    fn apply_stash(
        &self,
        at: &RepositoryLocation,
        stash: &StashEntry,
        drop: bool,
        cancel: &Cancel,
    ) -> Result<StashApplyResult>;
    fn drop_stash(&self, at: &RepositoryLocation, stash: &StashEntry, cancel: &Cancel) -> Result<()>;
    fn take_conflict_side(
        &self,
        at: &RepositoryLocation,
        path: &str,
        side: ConflictSide,
        cancel: &Cancel,
    ) -> Result<()>;
    fn cherry_pick(
        &self,
        at: &RepositoryLocation,
        commits: &[String],
        options: &CherryPickOptions,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult>;
}

impl Writes for Git {
    fn skip_cherry_pick(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        Git::skip_cherry_pick(self, at, progress, cancel)
    }

    fn abort_cherry_pick_noticing(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        Git::abort_cherry_pick_noticing(self, at, progress, cancel)
    }

    fn rows(&self, at: &RepositoryLocation) -> Result<Vec<Change>> {
        Ok(Git::status(self, at)?.changes)
    }

    fn stage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()> {
        Git::stage(self, at, files)
    }

    fn unstage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()> {
        Git::unstage(self, at, files)
    }

    fn commit(
        &self,
        at: &RepositoryLocation,
        message: &str,
        identity: Option<&Identity>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        Git::commit(self, at, message, identity, progress, cancel)
    }

    fn switch(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        Git::switch(self, at, branch, progress, cancel)
    }

    fn create_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()> {
        Git::create_branch(self, at, name)
    }

    fn delete_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()> {
        Git::delete_branch(self, at, name)
    }

    fn merge_branch(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
        source: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        Git::merge_branch(self, at, branch, head, source, progress, cancel)
    }

    fn undo_commit_with_placement(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
    ) -> Result<UndoCommitResult> {
        Git::undo_commit_with_placement(self, at, branch, head)
    }

    fn squash_commits(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
        commits: &[String],
        message: &str,
        identity: Option<&Identity>,
    ) -> Result<()> {
        Git::squash_commits(self, at, branch, head, commits, message, identity)
    }

    fn stashes(&self, at: &RepositoryLocation) -> Result<Vec<StashEntry>> {
        Git::stashes(self, at)
    }

    fn apply_lines(&self, at: &RepositoryLocation, request: &DiffRequest, pick: &LinePick) -> Result<()> {
        Git::apply_lines(self, at, request, pick)
    }

    fn rename_branch(&self, at: &RepositoryLocation, old: &str, new: &str) -> Result<()> {
        native_write::rename_branch(self, at, old, new, &Cancel::new())
    }

    fn continue_cherry_pick(
        &self,
        at: &RepositoryLocation,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        Git::continue_cherry_pick(self, at, progress, cancel)
    }

    fn add_submodule(
        &self,
        at: &RepositoryLocation,
        url: &str,
        path: &str,
        branch: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        Git::add_submodule(self, at, url, path, branch, progress, cancel)
    }

    fn stash(
        &self,
        at: &RepositoryLocation,
        message: Option<&str>,
        untracked: bool,
        cancel: &Cancel,
    ) -> Result<StashPushResult> {
        Git::stash(self, at, message, untracked, cancel)
    }

    fn apply_stash(
        &self,
        at: &RepositoryLocation,
        stash: &StashEntry,
        drop: bool,
        cancel: &Cancel,
    ) -> Result<StashApplyResult> {
        Git::apply_stash(self, at, stash, drop, cancel)
    }

    fn drop_stash(&self, at: &RepositoryLocation, stash: &StashEntry, cancel: &Cancel) -> Result<()> {
        Git::drop_stash(self, at, stash, cancel)
    }

    fn take_conflict_side(
        &self,
        at: &RepositoryLocation,
        path: &str,
        side: ConflictSide,
        cancel: &Cancel,
    ) -> Result<()> {
        Git::take_conflict_side(self, at, path, side, cancel)
    }

    fn cherry_pick(
        &self,
        at: &RepositoryLocation,
        commits: &[String],
        options: &CherryPickOptions,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<CherryPickResult> {
        Git::cherry_pick(self, at, commits, options, progress, cancel)
    }
}

/// Git, as it is typed, with these variables.
pub struct Plain {
    variables: Vec<(String, String)>,
}

/// How a command ended.
pub struct Done {
    pub code: i32,
    pub output: String,
    pub error: String,
}

impl Done {
    /// An error with what Git says (on standard error, else on standard output) when it failed.
    pub fn ok(self) -> Result<Done> {
        if self.code == 0 {
            return Ok(self);
        }
        let said = [&self.error, &self.output].into_iter().map(|text| text.trim()).find(|text| !text.is_empty());
        let message = said.map_or_else(|| format!("Git exited with code {}.", self.code), str::to_string);
        Err(GitError { message, exit_code: self.code }.into())
    }

    /// All that it wrote: standard error first, as the app shows it.
    fn said(&self) -> String {
        let parts = [self.error.trim(), self.output.trim()].into_iter().filter(|text| !text.is_empty());
        parts.collect::<Vec<_>>().join("\n")
    }

    fn has(&self, words: &str) -> bool {
        self.error.contains(words) || self.output.contains(words)
    }
}

impl Plain {
    pub fn with(variables: Vec<(String, String)>) -> Plain {
        Plain { variables }
    }

    /// The same with more variables.
    fn and(&self, more: Vec<(String, String)>) -> Plain {
        Plain { variables: self.variables.iter().cloned().chain(more).collect() }
    }

    /// `git <args>` in `directory`.
    pub fn run(&self, directory: &Path, args: &[&str]) -> Done {
        self.run_input(directory, args, None)
    }

    /// The same with `input` on standard input.
    pub fn run_input(&self, directory: &Path, args: &[&str], input: Option<&[u8]>) -> Done {
        let mut command = super::common::command();
        // (a terminal has no such variable; Git then also writes what it need not)
        command.env_remove("GIT_OPTIONAL_LOCKS").env("GIT_TERMINAL_PROMPT", "0");
        // (names in messages as they are, and nothing in colours)
        command.args(["--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false"]);
        command.current_dir(directory).args(args);
        command.envs(self.variables.iter().map(|(name, value)| (name, value)));
        command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("start Git");
        if let Some(input) = input {
            // (one that ends before it has read everything says why itself)
            let _ = child.stdin.take().expect("it is piped").write_all(input);
        }
        let done = child.wait_with_output().expect("wait for Git");
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Done { code: done.status.code().unwrap_or(-1), output: text(&done.stdout), error: text(&done.stderr) }
    }

    /// One line that Git answers, None when it finds nothing.
    fn asked(&self, directory: &Path, args: &[&str]) -> Option<String> {
        let done = self.run(directory, args);
        (done.code == 0).then(|| done.output.trim().to_string())
    }

    /// The stages that `ls-files --unmerged` has, with their paths.
    fn unmerged(&self, directory: &Path) -> Result<Vec<(String, String)>> {
        let list = self.run(directory, &["ls-files", "--unmerged", "-z"]).ok()?.output;
        let entries = list.split('\0').filter_map(|entry| entry.split_once('\t'));
        Ok(entries.map(|(what, path)| (what[what.len() - 1..].to_string(), path.to_string())).collect())
    }

    /// `git cherry-pick --continue` or `--skip`. (With standard input that is no terminal it opens no editor.)
    fn pick_goes_on(&self, at: &RepositoryLocation, step: &str) -> Result<CherryPickResult> {
        let directory = checkout(at);
        let tip = || self.asked(directory, &["rev-parse", "--verify", "--quiet", "HEAD"]);
        let (before, head) = (left_of_pick(at), tip());
        let quiet = self.and(vec![("GIT_EDITOR".to_string(), "true".to_string())]);
        let done = quiet.run(directory, &["cherry-pick", step]);
        match left_of_pick(at) {
            None if done.code == 0 => {
                let since = before.and_then(|before| before.original_head).or(head);
                self.picked(at, done, since.as_deref())
            }
            // it went no further, and says why
            Some(state)
                if done.code != 0
                    && before.is_some_and(|before| before.pick_head == state.pick_head)
                    && tip() == head =>
            {
                Err(done.ok().err().expect("it failed"))
            }
            Some(state) => self.stopped(at, done, state),
            None => Err(done.ok().err().expect("it failed")),
        }
    }

    /// The result of a cherry-pick that ended: the commits since `since`.
    fn picked(&self, at: &RepositoryLocation, done: Done, since: Option<&str>) -> Result<CherryPickResult> {
        let range = since.map_or("HEAD".to_string(), |since| format!("{since}..HEAD"));
        let created = self.run(checkout(at), &["rev-list", "--reverse", &range, "--"]).ok()?.output;
        Ok(CherryPickResult {
            state: None,
            stop: None,
            conflicted_paths: Vec::new(),
            message: done.said(),
            created: created.lines().map(str::to_string).collect(),
            notices: Vec::new(),
        })
    }

    /// The result of a cherry-pick that stopped, and why: conflicts, or a commit that changes nothing any more.
    fn stopped(&self, at: &RepositoryLocation, done: Done, state: CherryPickState) -> Result<CherryPickResult> {
        let is_begun = state.pick_head.is_some();
        let conflicted_paths = if is_begun { self.conflicts(checkout(at))? } else { Vec::new() };
        let is_empty = || self.run(checkout(at), &["diff-index", "--cached", "--quiet", "HEAD", "--"]).code == 0;
        let stop = match () {
            () if !conflicted_paths.is_empty() => CherryPickStop::Conflicts,
            () if is_begun && is_empty() => CherryPickStop::Empty,
            () => CherryPickStop::Other,
        };
        Ok(CherryPickResult {
            state: Some(state),
            stop: Some(stop),
            conflicted_paths,
            message: done.said(),
            created: Vec::new(),
            notices: Vec::new(),
        })
    }

    /// Each unmerged path once.
    fn conflicts(&self, directory: &Path) -> Result<Vec<String>> {
        let mut paths: Vec<String> = self.unmerged(directory)?.into_iter().map(|(_, path)| path).collect();
        paths.dedup();
        Ok(paths)
    }
}

/// `identity` for `git commit`, when it is complete.
fn who(identity: Option<&Identity>) -> Vec<(String, String)> {
    let identity = identity.filter(|identity| identity.is_complete());
    let of = |identity: &Identity| {
        ["AUTHOR", "COMMITTER"].map(|role| {
            [("NAME", &identity.name), ("EMAIL", &identity.email)]
                .map(|(part, value)| (format!("GIT_{role}_{part}"), value.clone()))
        })
    };
    identity.map(of).into_iter().flatten().flatten().collect()
}

fn strs(items: &[String]) -> Vec<&str> {
    items.iter().map(String::as_str).collect()
}

/// The files with a NUL after each, and the old names of those whose `code` says that they were renamed.
fn names(files: &[Change], code: impl Fn(&Change) -> char) -> String {
    let mut known = std::collections::HashSet::new();
    let all = files.iter().flat_map(|file| {
        let old = file.old_path.as_deref().filter(|_| code(file) == 'R');
        [Some(file.path.as_str()), old].into_iter().flatten()
    });
    all.filter(|name| known.insert(*name)).flat_map(|name| [name, "\0"]).collect()
}

/// The cherry-pick that Git's state files say is in progress. (`work` is a stamp of the engine for the index and the files in
/// conflict, not an answer of Git.)
fn left_of_pick(at: &RepositoryLocation) -> Option<CherryPickState> {
    let directory = checkout(at);
    let pick = oracle::cherry_pick(directory)?;
    // (a sequence of reverts is none)
    if pick.pick_head.is_none() && pick.current.is_none() && pick.remaining.is_empty() {
        return None;
    }
    let branch = Plain::with(Vec::new()).asked(directory, &["symbolic-ref", "--quiet", "HEAD"]);
    Some(CherryPickState {
        pick_head: pick.pick_head,
        current: pick.current,
        remaining: pick.remaining,
        applied: pick.applied,
        original_head: pick.original_head,
        record_origin: pick.record_origin,
        mainline: pick.mainline,
        no_commit: pick.no_commit,
        head: oracle::id(directory, "HEAD"),
        branch: branch.map(|name| name.trim_start_matches("refs/heads/").to_string()),
        work: None,
        unread: None,
    })
}

/// What an entry of the index has after some lines of a patch were taken.
struct Edited {
    content: Vec<u8>,
    /// There is no entry any more: every line of a deleted file was staged, or every line of a new one unstaged.
    ends: bool,
    /// The mode of a file that the patch makes or deletes.
    mode: String,
}

/// `entry` with the lines of `patch` (Git's, of one file) that `pick` names: put in, or `back` out of it again.
fn picked_lines(patch: &[u8], entry: &[u8], pick: &LinePick, back: bool) -> Edited {
    let had: Vec<&[u8]> = entry.split_inclusive(|byte| *byte == b'\n').collect();
    let mut has: Vec<Vec<u8>> = Vec::new();
    let (mut at, mut old, mut new, mut all) = (0, 0, 0, true);
    let (mut made, mut deleted) = (None, None);
    let lines: Vec<&[u8]> = patch.split_inclusive(|byte| *byte == b'\n').collect();
    let mut left = (0, 0);
    for (number, line) in lines.iter().enumerate() {
        if left == (0, 0) {
            let words = String::from_utf8_lossy(line);
            let words = words.trim_end();
            made = words.strip_prefix("new file mode ").map(str::to_string).or(made);
            deleted = words.strip_prefix("deleted file mode ").map(str::to_string).or(deleted);
            let Some(ranges) = words.strip_prefix("@@ -").and_then(|rest| rest.split_once(" @@")) else { continue };
            let range = |text: &str| -> (usize, usize) {
                let (start, count) = text.split_once(',').unwrap_or((text, "1"));
                (start.parse().expect("a line"), count.parse().expect("a count"))
            };
            let (before, after) = ranges.0.split_once(" +").expect("two ranges");
            let (before, after) = (range(before), range(after));
            (old, new, left) = (before.0, after.0, (before.1, after.1));
            let (start, count) = if back { after } else { before };
            let start = if count == 0 { start } else { start - 1 };
            has.extend(had[at..start].iter().map(|line| line.to_vec()));
            at = start;
            continue;
        }
        let (mark, text) = line.split_first().expect("a line of a hunk");
        // (after a last line without a line feed Git says so)
        let is_last = lines.get(number + 1).is_some_and(|next| next.starts_with(b"\\"));
        let text = if is_last { &text[..text.len() - 1] } else { text };
        let is_picked = match mark {
            b'-' => pick.removed.iter().any(|line| line.number as usize == old),
            b'+' => pick.added.iter().any(|line| line.number as usize == new),
            _ => false,
        };
        // the entry has the lines of one side
        let (in_entry, goes) = match mark {
            b'-' => (!back, !back && is_picked),
            b'+' => (back, back && is_picked),
            b'\\' => continue,
            _ => (true, false),
        };
        if in_entry {
            has.extend((!goes).then(|| had[at].to_vec()));
            at += 1;
        } else if is_picked {
            has.push(text.to_vec());
        }
        all &= is_picked || !matches!(mark, b'-' | b'+');
        if *mark != b'+' {
            (old, left.0) = (old + 1, left.0 - 1);
        }
        if *mark != b'-' {
            (new, left.1) = (new + 1, left.1 - 1);
        }
    }
    has.extend(had[at..].iter().map(|line| line.to_vec()));
    // a line that is not the last one any more ends like the others
    let count = has.len();
    for line in has.iter_mut().take(count.saturating_sub(1)).filter(|line| !line.ends_with(b"\n")) {
        line.push(b'\n');
    }
    let ends = all && if back { made.is_some() } else { deleted.is_some() };
    Edited { content: has.concat(), ends, mode: made.or(deleted).unwrap_or_default() }
}

/// A patch that takes away every line of `old` and puts in every line of `new` (None: there is no file).
fn whole_patch(path: &str, mode: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> Vec<u8> {
    let name = |side: &str| format!("\"{side}/{}\"", path.replace('\\', "\\\\").replace('"', "\\\""));
    let mut patch = format!("diff --git {} {}\n", name("a"), name("b"));
    match (old, new) {
        (None, _) => patch += &format!("new file mode {mode}\n"),
        (_, None) => patch += &format!("deleted file mode {mode}\n"),
        _ => {}
    }
    let side = |file: Option<&[u8]>, side: &str| file.map_or("/dev/null".to_string(), |_| name(side));
    patch += &format!("--- {}\n+++ {}\n", side(old, "a"), side(new, "b"));
    let lines = |file: Option<&[u8]>| -> Vec<Vec<u8>> {
        let lines = file.unwrap_or_default().split_inclusive(|byte| *byte == b'\n');
        lines.map(<[u8]>::to_vec).collect()
    };
    let (old, new) = (lines(old), lines(new));
    let range = |lines: &[Vec<u8>]| format!("{},{}", usize::from(!lines.is_empty()), lines.len());
    let mut patch = (patch + &format!("@@ -{} +{} @@\n", range(&old), range(&new))).into_bytes();
    for (mark, line) in old.iter().map(|line| (b'-', line)).chain(new.iter().map(|line| (b'+', line))) {
        patch.push(mark);
        patch.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            patch.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    }
    patch
}

fn checkout(at: &RepositoryLocation) -> &Path {
    at.worktree_path.as_deref().expect("a checkout")
}

impl Writes for Plain {
    /// `git status --porcelain=v2`
    fn rows(&self, at: &RepositoryLocation) -> Result<Vec<Change>> {
        oracle::status_changes(checkout(at)).map_err(anyhow::Error::msg)
    }

    /// `git add -A` for the files, and for the old name of one that was renamed
    fn stage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()> {
        let paths = names(files, |file| file.worktree_code);
        let args = ["--literal-pathspecs", "add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"];
        self.run_input(checkout(at), &args, Some(paths.as_bytes())).ok().map(drop)
    }

    /// `git restore --staged` for the files, and for the old name of one that was renamed; `git rm --cached -f` where there
    /// is no commit yet
    fn unstage(&self, at: &RepositoryLocation, files: &[Change]) -> Result<()> {
        let directory = checkout(at);
        let paths = names(files, |file| file.index_code);
        let does = match self.asked(directory, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Some(_) => ["restore", "--staged"],
            None => ["rm", "--cached"],
        };
        let mut args = [&["--literal-pathspecs"], &does[..]].concat();
        args.extend((does[0] == "rm").then_some("-f"));
        args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        self.run_input(directory, &args, Some(paths.as_bytes())).ok().map(drop)
    }

    /// `git commit --message <message>`
    fn commit(
        &self,
        at: &RepositoryLocation,
        message: &str,
        identity: Option<&Identity>,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<()> {
        self.and(who(identity)).run(checkout(at), &["commit", "--message", message]).ok().map(drop)
    }

    /// `git switch <branch>`
    fn switch(&self, at: &RepositoryLocation, branch: &str, _: Option<&dyn Fn(Progress)>, _: &Cancel) -> Result<()> {
        self.run(checkout(at), &["switch", "--", branch]).ok().map(drop)
    }

    /// `git switch --create <name>`
    fn create_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()> {
        self.run(checkout(at), &["switch", "--create", name]).ok().map(drop)
    }

    /// `git branch --delete <name>`
    fn delete_branch(&self, at: &RepositoryLocation, name: &str) -> Result<()> {
        self.run(checkout(at), &["branch", "--delete", "--", name]).ok().map(drop)
    }

    /// `git merge --ff --no-edit <source>`, with the name that the app gives the branch: `refs/heads/<source>` where
    /// something else is called that, too
    fn merge_branch(
        &self,
        at: &RepositoryLocation,
        _: &str,
        _: &str,
        source: &str,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<()> {
        let directory = checkout(at);
        // (what Git takes the short name for; one that it does not know is given to it as it is)
        let taken = self.run(directory, &["rev-parse", "--symbolic-full-name", source]);
        let long = format!("refs/heads/{source}");
        let is_branch = taken.code != 0 || (taken.output.trim() == long && taken.error.is_empty());
        let name = if is_branch { source } else { &long };
        self.run(directory, &["merge", "--ff", "--no-edit", "--", name]).ok().map(drop)
    }

    /// The branch set to the parent and, with nothing staged, the index too. (As `git reset HEAD~1` does, which has its own
    /// words for the reflog, unstages everything and has no way back from a first commit.)
    fn undo_commit_with_placement(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
    ) -> Result<UndoCommitResult> {
        let directory = checkout(at);
        let said = self.run(directory, &["log", "--no-walk", "--no-notes", "--format=%B", head]).ok()?.output;
        let parent = self.asked(directory, &["rev-parse", "--verify", "--quiet", &format!("{head}^1")]);
        let staged = ["diff", "--cached", "--quiet", "--no-ext-diff", "--ita-invisible-in-index", head, "--"];
        let staged = self.run(directory, &staged).code == 1;
        self.run(directory, &["update-ref", "-m", "save commit before undo", "ORIG_HEAD", head]).ok()?;
        let name = format!("refs/heads/{branch}");
        match &parent {
            Some(parent) => self.run(directory, &["update-ref", "-m", "undo last commit", &name, parent, head]),
            None => self.run(directory, &["update-ref", "-d", &name, head]),
        }
        .ok()?;
        if !staged {
            let to = parent.as_ref().map_or(vec!["--empty"], |parent| vec!["--reset", parent]);
            self.run(directory, &[&["read-tree"], &to[..]].concat()).ok()?;
        }
        Ok(UndoCommitResult { message: said.trim_end_matches(['\r', '\n']).to_string(), staged })
    }

    /// `git commit-tree` for one commit with the tree of the newest of `commits`, then for every later commit as it is
    fn squash_commits(
        &self,
        at: &RepositoryLocation,
        branch: &str,
        head: &str,
        commits: &[String],
        message: &str,
        identity: Option<&Identity>,
    ) -> Result<()> {
        let directory = checkout(at);
        let order = [&["rev-list", "--topo-order", "--no-walk=sorted"], &strs(commits)[..]].concat();
        let order = self.run(directory, &order).ok()?.output;
        let is_after = |a: &str, b: &str| self.run(directory, &["merge-base", "--is-ancestor", b, a]).code == 0;
        let newest = order.lines().find(|id| order.lines().all(|other| is_after(id, other))).expect("the newest");
        let oldest = order.lines().find(|id| order.lines().all(|other| is_after(other, id))).expect("the oldest");
        let signs = self.asked(directory, &["config", "--type=bool", "--get", "commit.gpgsign"]);
        let signs = signs.as_deref() == Some("true");
        let make = |tree: &str, parent: Option<&str>, message: &str, who: Vec<(String, String)>| -> Result<String> {
            let mut args = vec!["commit-tree", tree];
            args.extend(parent.into_iter().flat_map(|parent| ["-p", parent]));
            args.extend(signs.then_some("-S"));
            args.extend(["-F", "-"]);
            let made = self.and(who).run_input(directory, &args, Some(message.as_bytes())).ok()?;
            Ok(made.output.trim().to_string())
        };
        let parent = self.asked(directory, &["rev-parse", "--verify", "--quiet", &format!("{oldest}^1")]);
        let mut tip = make(&format!("{newest}^{{tree}}"), parent.as_deref(), message, who(identity))?;
        let later =
            self.run(directory, &["rev-list", "--reverse", "--first-parent", &format!("{newest}..{head}")]).ok()?;
        for commit in later.output.lines() {
            let one = |format: &str| -> Result<String> {
                let args = ["log", "-1", "--no-notes", "--encoding=UTF-8", "-z", &format!("--format={format}"), commit];
                Ok(self.run(directory, &args).ok()?.output.trim_end_matches('\0').to_string())
            };
            let mut who = Vec::new();
            for (role, of) in [("AUTHOR", 'a'), ("COMMITTER", 'c')] {
                for (part, format) in [("NAME", "n"), ("EMAIL", "e"), ("DATE", "I")] {
                    who.push((format!("GIT_{role}_{part}"), one(&format!("%{of}{format}"))?));
                }
            }
            tip = make(&format!("{commit}^{{tree}}"), Some(&tip), &one("%B")?, who)?;
        }
        let name = format!("refs/heads/{branch}");
        self.run(directory, &["update-ref", "-m", "squash selected commits", &name, &tip, head]).ok().map(drop)
    }

    /// `git apply --cached` of a patch from what the index has to what it has with these lines of `git diff`
    fn apply_lines(&self, at: &RepositoryLocation, request: &DiffRequest, pick: &LinePick) -> Result<()> {
        use super::common::oracle;
        let shown = oracle::diff(request, false).map_err(anyhow::Error::msg)?;
        let entry = oracle::blob(checkout(at), &format!(":{}", request.path), u64::MAX);
        let edit = picked_lines(&shown, entry.as_deref().unwrap_or_default(), pick, request.kind == DiffKind::Index);
        let new = (!edit.ends).then_some(edit.content);
        let patch = whole_patch(&request.path, &edit.mode, entry.as_deref(), new.as_deref());
        self.run_input(checkout(at), &["apply", "--cached", "--whitespace=nowarn", "-"], Some(&patch)).ok().map(drop)
    }

    /// `git branch -m <old> <new>`
    fn rename_branch(&self, at: &RepositoryLocation, old: &str, new: &str) -> Result<()> {
        self.run(checkout(at), &["branch", "-m", old, new]).ok().map(drop)
    }

    /// `git cherry-pick --continue`
    fn continue_cherry_pick(
        &self,
        at: &RepositoryLocation,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<CherryPickResult> {
        self.pick_goes_on(at, "--continue")
    }

    /// `git cherry-pick --skip`
    fn skip_cherry_pick(
        &self,
        at: &RepositoryLocation,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<CherryPickResult> {
        self.pick_goes_on(at, "--skip")
    }

    /// `git cherry-pick --abort`, with its warning when it takes nothing back
    fn abort_cherry_pick_noticing(
        &self,
        at: &RepositoryLocation,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<Vec<String>> {
        const MOVED: &str = "You seem to have moved HEAD. Not rewinding, check your HEAD!";
        let done = self.run(checkout(at), &["cherry-pick", "--abort"]).ok()?;
        Ok(done.has(MOVED).then(|| MOVED.to_string()).into_iter().collect())
    }

    /// `git submodule add [-b <branch>] <url> <path>`
    fn add_submodule(
        &self,
        at: &RepositoryLocation,
        url: &str,
        path: &str,
        branch: Option<&str>,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<Vec<String>> {
        let mut args = vec!["submodule", "add"];
        args.extend(branch.into_iter().flat_map(|branch| ["-b", branch]));
        args.extend(["--", url, path]);
        self.run(checkout(at), &args).ok().map(|_| Vec::new())
    }

    /// The reflog of `refs/stash`, newest first
    fn stashes(&self, at: &RepositoryLocation) -> Result<Vec<StashEntry>> {
        let list = oracle::stashes(checkout(at)).into_iter().enumerate();
        Ok(list
            .map(|(index, (id, subject, created))| StashEntry {
                index,
                id,
                message: subject.clone(),
                subject,
                branch: None,
                is_work_in_progress: false,
                created,
                parents: Vec::new(),
            })
            .collect())
    }

    /// `git stash push [--include-untracked] [--message <message>]`
    fn stash(
        &self,
        at: &RepositoryLocation,
        message: Option<&str>,
        untracked: bool,
        _: &Cancel,
    ) -> Result<StashPushResult> {
        const TIP: [&str; 4] = ["rev-parse", "--verify", "--quiet", "refs/stash"];
        let directory = checkout(at);
        let before = self.asked(directory, &TIP);
        let mut args = vec!["stash", "push"];
        args.extend(untracked.then_some("--include-untracked"));
        args.extend(message.into_iter().flat_map(|message| ["--message", message]));
        let done = self.run(directory, &args).ok()?;
        let said = [done.output, done.error].concat();
        let left = said.lines().filter_map(|line| line.strip_prefix("Ignoring path ")).map(str::to_string).collect();
        let id = self.asked(directory, &TIP).filter(|tip| before.as_ref() != Some(tip));
        Ok(StashPushResult { created: id.is_some(), id, left, with_a_git: Vec::new() })
    }

    /// `git stash apply --index <stash>`, without `--index` when Git says that the staged state does not fit, then
    /// `git stash drop`
    fn apply_stash(
        &self,
        at: &RepositoryLocation,
        stash: &StashEntry,
        drop: bool,
        cancel: &Cancel,
    ) -> Result<StashApplyResult> {
        let directory = checkout(at);
        let tree = |part: &str| self.asked(directory, &["rev-parse", &format!("{}{part}^{{tree}}", stash.id)]);
        let has_staged = tree("^1") != tree("^2");
        let mut done = self.run(directory, &["stash", "apply", "--index", &stash.id]);
        let fits = done.code == 0 || !(done.has("onflicts in index") || done.has("ry without --index"));
        if !fits {
            done = self.run(directory, &["stash", "apply", &stash.id]);
        }
        let conflicts = if done.code == 0 { Vec::new() } else { self.conflicts(directory)? };
        if conflicts.is_empty() {
            done.ok()?;
            if drop {
                self.drop_stash(at, stash, cancel)?;
            }
            return Ok(StashApplyResult {
                index_restored: fits || !has_staged,
                conflicts,
                dropped: drop,
                notices: Vec::new(),
            });
        }
        // (with conflicts Git brings no staged state back)
        Ok(StashApplyResult { index_restored: !has_staged, conflicts, dropped: false, notices: Vec::new() })
    }

    /// `git stash drop stash@{n}`
    fn drop_stash(&self, at: &RepositoryLocation, stash: &StashEntry, _: &Cancel) -> Result<()> {
        self.run(checkout(at), &["stash", "drop", "--quiet", &format!("stash@{{{}}}", stash.index)]).ok().map(drop)
    }

    /// `git checkout --ours|--theirs -- <path>`, or the file deleted where that side has none, then `git add -A -- <path>`
    fn take_conflict_side(&self, at: &RepositoryLocation, path: &str, side: ConflictSide, _: &Cancel) -> Result<()> {
        let directory = checkout(at);
        let (stage, option) = if side == ConflictSide::Ours { ("2", "--ours") } else { ("3", "--theirs") };
        let stages: Vec<String> =
            self.unmerged(directory)?.into_iter().filter(|(_, of)| of == path).map(|(stage, _)| stage).collect();
        assert!(!stages.is_empty(), "{path} has no conflict");
        if stages.iter().any(|of| of == stage) {
            self.run(directory, &["--literal-pathspecs", "checkout", option, "--", path]).ok()?;
        } else if directory.join(path).symlink_metadata().is_ok_and(|file| !file.is_dir()) {
            std::fs::remove_file(directory.join(path))?;
        }
        self.run(directory, &["--literal-pathspecs", "add", "-A", "--", path]).ok().map(drop)
    }

    /// `git cherry-pick [-x] [-m <parent>] [--no-commit] <commit>...`, and `--quit` when nothing was begun (Git
    /// leaves an empty sequence then)
    fn cherry_pick(
        &self,
        at: &RepositoryLocation,
        commits: &[String],
        options: &CherryPickOptions,
        _: Option<&dyn Fn(Progress)>,
        _: &Cancel,
    ) -> Result<CherryPickResult> {
        let directory = checkout(at);
        let tip = || self.asked(directory, &["rev-parse", "--verify", "--quiet", "HEAD"]);
        let head = tip();
        let options = options.arguments();
        let args = ["cherry-pick"].into_iter().chain(options.iter().chain(commits).map(String::as_str));
        let done = self.run(directory, &args.collect::<Vec<_>>());
        if done.code == 0 {
            return self.picked(at, done, head.as_deref());
        }
        let state = left_of_pick(at);
        let is_not_begun = |state: &CherryPickState| {
            state.pick_head.is_none() && state.applied.is_empty() && state.original_head == head && tip() == head
        };
        match state {
            Some(state) if !is_not_begun(&state) => self.stopped(at, done, state),
            state => {
                if state.is_some() {
                    self.run(directory, &["cherry-pick", "--quit"]).ok()?;
                }
                Err(done.ok().err().expect("it failed"))
            }
        }
    }
}
