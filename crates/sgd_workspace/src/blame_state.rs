//! Who last changed each line of the file a pane shows: the reading, what is known so far, what the column says, and
//! the way back through "Blame before this change". The latest request wins; one that is replaced or closed is
//! cancelled, and so is the one the status row's Cancel is pressed for.

use crate::formatting::RelativeTimeFormatter;
use crate::operations::{OperationId, OperationOptions, OperationTracker};
use crate::threading::caught;
use chrono::{DateTime, Local, TimeZone};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{
    BlameAt, BlameCheckoutNotShown, BlameCommit, BlameEvent, BlameGroup, BlameIgnored, BlameIgnoredShown, BlameRequest,
    Cancel, CancelOnDrop, DiffKind, DiffRequest, Git, RepositoryLocation,
};
use sgd_model::Document;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Which file, as of when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameTarget {
    pub path: String,
    /// The commit whose file is blamed (a full id); None: the working file, with what is not committed.
    pub commit: Option<String>,
    /// The line to go to, from 1.
    pub line: Option<u32>,
}

/// Where the file is read, and what shows the progress.
#[derive(Clone)]
pub struct BlameSource {
    pub git: Git,
    pub location: RepositoryLocation,
    /// The checked-out commit: what is shown where the working file cannot be.
    pub head: Option<String>,
    pub operations: Entity<OperationTracker>,
}

#[derive(Debug, Clone)]
pub enum BlameStateEvent {
    /// The text that is blamed, before who changed it.
    Text(Arc<Vec<u8>>),
    /// Another file or another commit is being read.
    Retargeted,
    /// The reading failed and there is no text.
    Failed(SharedString),
}

/// What the column says about a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLabel {
    /// The first eight digits; empty for what is not committed.
    pub short_id: SharedString,
    pub author: SharedString,
    /// "3 months ago"; empty for what is not committed.
    pub ago: SharedString,
    pub subject: SharedString,
    /// Subject, author and date, for the tooltip and the screen reader.
    pub details: SharedString,
}

/// One part of the answer, as the worker sends it.
enum Part {
    Text(Vec<u8>),
    Of(Box<BlameCommit>),
    Commit(Box<BlameCommit>),
    Group(Box<BlameGroup>),
}

impl From<BlameEvent<'_>> for Part {
    fn from(event: BlameEvent<'_>) -> Self {
        match event {
            BlameEvent::Text(text) => Part::Text(text.to_vec()),
            BlameEvent::Of(commit) => Part::Of(Box::new(commit.clone())),
            BlameEvent::Commit(commit) => Part::Commit(Box::new(commit.clone())),
            BlameEvent::Group(group) => Part::Group(Box::new(group.clone())),
        }
    }
}

/// The whole answer, as the state keeps it (made on the worker: a file can have as many groups as lines).
struct Answer {
    text: Vec<u8>,
    of: Option<BlameCommit>,
    commits: Vec<BlameCommit>,
    groups: BTreeMap<u32, BlameGroup>,
    ignored: Option<BlameIgnoredShown>,
}

const STOPPED: &str = "Stopped: the lines without a name were not looked up.";
const STOPPED_BEFORE: &str = "Stopped before the file was read.";
const STOPPED_AGAIN: &str = "Stopped: the file has changed since these names were looked up.";

/// Why the file of a comparison has no blame; None when it has one. A comparison that is still read, or that could not
/// be, says nothing against it: the blame has its own words where it cannot be read either.
pub fn refusal(request: Option<&DiffRequest>, document: Option<&Document>) -> Option<&'static str> {
    let Some(request) = request else { return Some("Select a file first") };
    let unread = Document::default();
    let header = &document.unwrap_or(&unread).header;
    let link = |mode: &Option<String>| mode.as_deref() == Some("120000");
    if header.is_submodule {
        Some("A submodule has no lines")
    } else if link(&header.new_mode) || (header.new_mode.is_none() && link(&header.old_mode)) {
        Some("A link has no lines")
    } else if header.is_binary
        || document.is_some_and(|document| document.message.as_deref() == Some("Binary file changed"))
    {
        Some("A binary file has no lines")
    } else if header.is_deleted {
        Some(if request.kind == DiffKind::Commit { "This commit deleted the file" } else { "The file is deleted" })
    } else if request.kind == DiffKind::Untracked || (request.kind != DiffKind::Commit && header.is_new) {
        Some("A new file has no history yet")
    } else {
        None
    }
}

#[derive(Default)]
pub struct BlameState {
    source: Option<BlameSource>,
    target: Option<BlameTarget>,
    /// Where "Back" goes, the latest last.
    back: Vec<BlameTarget>,
    ignore_whitespace: bool,
    /// The lines that have an origin, by the first of them.
    groups: BTreeMap<u32, BlameGroup>,
    commits: Vec<BlameCommit>,
    of: Option<BlameCommit>,
    has_text: bool,
    running: bool,
    /// The file changed while it was read: it is read again after that.
    stale: bool,
    /// The working file cannot be shown, and the last commit is in its place.
    fell_back: bool,
    operation: Option<OperationId>,
    /// The standing line above the text: what is not shown, and why.
    notice: Option<SharedString>,
    generation: u64,
    cancel: Option<CancelOnDrop>,
    task: Option<Task<()>>,
}

impl EventEmitter<BlameStateEvent> for BlameState {}

/// What a reading leaves on the screen until it has something in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    Nothing,
    /// The lines: it is the same file, and only the names may be others.
    Text,
    /// The lines and their names, until the whole answer is there.
    All,
}

/// "3 commits that your settings ignore (.git-blame-ignore-revs) are shown here: …"
fn ignored_line(commits: usize, file: &str) -> String {
    let (noun, verb, them) = if commits == 1 {
        ("commit that your settings ignore", "is", "it")
    } else {
        ("commits that your settings ignore", "are", "them")
    };
    format!("{commits} {noun} ({file}) {verb} shown here: Simple Git Desktop doesn't look behind {them} yet.")
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// When the author wrote a commit, in the local zone; `None` where the commit doesn't say (0, as with Git).
fn written(commit: &BlameCommit) -> Option<DateTime<Local>> {
    (commit.time != 0).then(|| Local.timestamp_opt(commit.time, 0).single())?
}

/// The column's words for a commit, as of `now`.
pub fn label<Tz: TimeZone>(commit: &BlameCommit, now: &DateTime<Tz>) -> BlameLabel {
    if commit.uncommitted {
        return BlameLabel {
            short_id: SharedString::default(),
            author: "Not committed".into(),
            ago: SharedString::default(),
            subject: "Not committed yet".into(),
            details: "Not committed yet: this line is only in your working folder or the index.".into(),
        };
    }
    let date = written(commit);
    let ago = date.as_ref().map_or_else(String::new, |date| RelativeTimeFormatter::relative_at(date, now));
    let long = date.as_ref().map_or_else(|| "No date".to_string(), RelativeTimeFormatter::absolute);
    BlameLabel {
        short_id: commit.id.get(..8).unwrap_or(&commit.id).to_string().into(),
        author: commit.author.clone().into(),
        ago: ago.into(),
        subject: commit.summary.clone().into(),
        details: format!("{}\n\n{} <{}>\n{long}", commit.summary, commit.author, commit.email).into(),
    }
}

/// [`label`] as of now.
pub fn label_now(commit: &BlameCommit) -> BlameLabel {
    label(commit, &Local::now())
}

impl BlameState {
    pub fn target(&self) -> Option<&BlameTarget> {
        self.target.as_ref()
    }

    /// The commit whose file is shown, once it is known; None for the working file.
    pub fn of(&self) -> Option<&BlameCommit> {
        self.of.as_ref()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn ignore_whitespace(&self) -> bool {
        self.ignore_whitespace
    }

    /// The group that has `line` and its commit, when the line's origin is known.
    pub fn group_at(&self, line: u32) -> Option<(&BlameGroup, &BlameCommit)> {
        let (_, group) = self.groups.range(..=line).next_back()?;
        if line >= group.first_line + group.lines {
            return None;
        }
        Some((group, self.commits.get(group.commit)?))
    }

    /// The groups that have a line from `first` to `last`, in order, with their commits.
    pub fn groups_in(&self, first: u32, last: u32) -> impl Iterator<Item = (&BlameGroup, &BlameCommit)> {
        let begin = self.groups.range(..=first).next_back().map_or(first, |(start, _)| *start);
        self.groups
            .range(begin..=last.max(begin))
            .filter(move |(_, group)| group.first_line + group.lines > first && group.first_line <= last)
            .filter_map(|(_, group)| Some((group, self.commits.get(group.commit)?)))
    }

    /// The lines from `first` to `last` whose origin is not known (yet), as stretches of first and last line.
    pub fn gaps_in(&self, first: u32, last: u32) -> Vec<(u32, u32)> {
        let mut gaps = Vec::new();
        let mut next = first;
        for (group, _) in self.groups_in(first, last) {
            if group.first_line > next {
                gaps.push((next, group.first_line - 1));
            }
            next = next.max(group.first_line + group.lines);
        }
        if next <= last {
            gaps.push((next, last));
        }
        gaps
    }

    /// The first line of the next or previous group after or before `line`.
    pub fn next_group(&self, line: u32, forward: bool) -> Option<u32> {
        if forward {
            return self.groups.range(line + 1..).next().map(|(first, _)| *first);
        }
        self.groups.range(..line).next_back().map(|(first, _)| *first)
    }

    /// Reads the blame of `target`; "Back" starts anew from here.
    pub fn open(&mut self, source: BlameSource, target: BlameTarget, cx: &mut Context<Self>) {
        self.source = Some(source);
        self.back.clear();
        self.start(target, None, Keep::Nothing, cx);
    }

    /// The working file or the checked-out commit is another now: the file is read again, and what is shown stays until
    /// the answer is there. A reading that runs is not disturbed: a file that is written again and again would never be
    /// answered for.
    pub fn refresh(&mut self, head: Option<String>, cx: &mut Context<Self>) {
        let Some(mut target) = self.target.clone().filter(|target| target.commit.is_none() || self.fell_back) else {
            return;
        };
        if let Some(source) = &mut self.source {
            source.head = head;
        }
        if self.running {
            self.stale = true;
            return;
        }
        target.commit = None;
        let keep = if self.has_text { Keep::All } else { Keep::Nothing };
        self.start(target, None, keep, cx);
    }

    /// Ends the reading without a word: nothing shows what it finds.
    pub fn give_up(&mut self, cx: &mut Context<Self>) {
        if self.running {
            self.stop(cx);
            cx.notify();
        }
    }

    /// "Blame before this change": the file as it was before the commit of the group at `line`.
    pub fn before(&mut self, line: u32, cx: &mut Context<Self>) {
        let Some((group, _)) = self.group_at(line) else { return };
        let Some(previous) = group.previous.clone() else { return };
        // (the line's place in the group's commit is the nearest there is to its place before it)
        let near = group.original_line + (line - group.first_line);
        let Some(mut from) = self.target.clone() else { return };
        from.line = Some(line);
        self.back.push(from);
        let target = BlameTarget { path: previous.path, commit: Some(previous.commit), line: Some(near) };
        self.start(target, None, Keep::Nothing, cx);
    }

    /// Back to the file before the last "Blame before this change"; false when there is none.
    pub fn back(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(target) = self.back.pop() else { return false };
        self.start(target, None, Keep::Nothing, cx);
        true
    }

    /// Reads the same file again with or without white space counting; its lines stay where they are.
    pub fn set_ignore_whitespace(&mut self, ignore: bool, line: Option<u32>, cx: &mut Context<Self>) {
        if self.ignore_whitespace == ignore {
            return;
        }
        self.ignore_whitespace = ignore;
        if let Some(mut target) = self.target.clone() {
            target.line = line;
            if self.fell_back {
                target.commit = None;
            }
            let keep = if self.has_text { Keep::Text } else { Keep::Nothing };
            self.start(target, None, keep, cx);
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        self.source = None;
        self.target = None;
        self.back.clear();
        self.clear();
        cx.notify();
    }

    fn clear(&mut self) {
        self.groups.clear();
        self.commits.clear();
        self.of = None;
        self.has_text = false;
        self.notice = None;
    }

    /// As if Cancel had come when only the groups that begin before `line` were known.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_short(&mut self, line: u32, cx: &mut Context<Self>) {
        self.groups.retain(|first, _| *first < line);
        self.notice = Some(STOPPED.into());
        cx.notify();
    }

    /// Cancels what runs and takes it off the status row.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.cancel = None;
        self.task = None;
        self.running = false;
        self.stale = false;
        if let (Some(id), Some(source)) = (self.operation.take(), &self.source) {
            source.operations.update(cx, |operations, cx| operations.complete(id, None, Vec::new(), cx));
        }
    }

    fn start(&mut self, target: BlameTarget, notice: Option<SharedString>, keep: Keep, cx: &mut Context<Self>) {
        self.stop(cx);
        match keep {
            Keep::Nothing => self.clear(),
            Keep::Text => {
                self.groups.clear();
                self.commits.clear();
            }
            Keep::All => {}
        }
        self.notice = notice;
        self.fell_back = false;
        self.target = Some(target.clone());
        let Some(source) = self.source.clone() else { return };
        if keep == Keep::Nothing {
            cx.emit(BlameStateEvent::Retargeted);
        }
        let request = BlameRequest {
            path: target.path.clone(),
            at: target.commit.clone().map_or(BlameAt::Checkout, BlameAt::Commit),
            ignore_whitespace: self.ignore_whitespace,
            lines: None,
            // (the answer without the list, which says whether the list would have changed it)
            ignored: BlameIgnored::Shown,
        };
        let text = format!("Reading who changed {}…", name_of(&target.path));
        let operation =
            source.operations.update(cx, |operations, cx| operations.start(text, OperationOptions::READ, cx)).ok();
        let cancel = operation.as_ref().map_or_else(Cancel::new, |operation| operation.cancel().clone());
        self.operation = operation.map(|operation| operation.id());
        self.cancel = Some(CancelOnDrop(cancel.clone()));
        self.running = true;
        let generation = self.generation;
        let (send, mut receive) = unbounded::<Part>();
        let (git, location) = (source.git.clone(), source.location.clone());
        self.task = Some(cx.spawn(async move |this, cx| {
            let worker = cx.background_spawn(caught(async move {
                git.blame(
                    &location,
                    &request,
                    // (moved in, so that the channel ends with this call and not with the task)
                    &mut move |event| {
                        if keep != Keep::All {
                            let _ = send.unbounded_send(Part::from(event));
                        }
                    },
                    &cancel,
                )
                .map(|blame| Answer {
                    text: blame.text,
                    of: blame.of,
                    commits: blame.commits,
                    groups: blame.groups.into_iter().map(|group| (group.first_line, group)).collect(),
                    ignored: blame.ignored,
                })
            }));
            while let Some(first) = receive.next().await {
                let mut parts = vec![first];
                while let Ok(part) = receive.try_recv() {
                    parts.push(part);
                }
                if this.update(cx, |this, cx| this.take(generation, parts, cx)).is_err() {
                    return;
                }
            }
            let result = worker.await.map_err(anyhow::Error::msg).and_then(|answer| answer);
            this.update(cx, |this, cx| this.done(generation, keep, result, cx)).ok();
        }));
        cx.notify();
    }

    fn take(&mut self, generation: u64, parts: Vec<Part>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        for part in parts {
            match part {
                Part::Text(text) => {
                    // (it comes again when a held file made the reading start over)
                    self.groups.clear();
                    self.commits.clear();
                    self.has_text = true;
                    cx.emit(BlameStateEvent::Text(Arc::new(text)));
                }
                Part::Of(commit) => self.of = Some(*commit),
                Part::Commit(commit) => self.commits.push(*commit),
                Part::Group(group) => {
                    self.groups.insert(group.first_line, *group);
                }
            }
        }
        cx.notify();
    }

    fn done(&mut self, generation: u64, keep: Keep, result: anyhow::Result<Answer>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.running = false;
        let stale = std::mem::take(&mut self.stale);
        self.cancel = None;
        let operation = self.operation.take();
        let Some(source) = self.source.clone() else { return };
        let cancelled = result.as_ref().err().is_some_and(sgd_core::is_cancelled);
        if let Some(id) = operation {
            source.operations.update(cx, |operations, cx| match cancelled {
                true => operations.cancelled(id, cx),
                false => operations.complete(id, None, Vec::new(), cx),
            });
        }
        match result {
            Ok(answer) => {
                self.of = answer.of;
                self.commits = answer.commits;
                self.groups = answer.groups;
                if keep == Keep::All {
                    cx.emit(BlameStateEvent::Text(Arc::new(answer.text)));
                }
                if let Some(ignored) = answer.ignored {
                    let line = ignored_line(ignored.commits, &ignored.file);
                    self.notice = Some(match self.notice.take() {
                        Some(before) => format!("{before} {line}").into(),
                        None => line.into(),
                    });
                }
            }
            Err(_) if cancelled => {
                if keep == Keep::All {
                    self.notice = Some(STOPPED_AGAIN.into());
                } else if self.has_text {
                    self.notice = Some(STOPPED.into());
                } else {
                    cx.emit(BlameStateEvent::Failed(STOPPED_BEFORE.into()));
                }
            }
            Err(error) => {
                // What is not committed cannot be shown: the last commit is, and the line above the text says so.
                if let Some(not_shown) = error.downcast_ref::<BlameCheckoutNotShown>()
                    && let (Some(head), Some(mut target)) = (source.head.clone(), self.target.clone())
                    && target.commit.is_none()
                {
                    target.commit = Some(head);
                    let notice = format!("{not_shown} This is the last commit.");
                    self.start(target, Some(notice.into()), keep, cx);
                    self.fell_back = true;
                    self.stale = stale;
                    return;
                }
                let message = SharedString::from(format!("{error:#}"));
                if self.has_text && keep != Keep::All {
                    self.notice = Some(message);
                } else {
                    cx.emit(BlameStateEvent::Failed(message));
                }
            }
        }
        if stale && !cancelled {
            self.refresh(source.head, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_ignored_commit_is_it_and_more_are_them() {
        let one = ignored_line(1, ".git-blame-ignore-revs");
        assert_eq!(
            one,
            "1 commit that your settings ignore (.git-blame-ignore-revs) is shown here: Simple Git Desktop doesn't \
             look behind it yet."
        );
        assert!(ignored_line(2, "list").ends_with("doesn't look behind them yet."));
    }

    #[test]
    fn the_lines_between_the_known_groups_are_gaps() {
        let mut state = BlameState::default();
        assert_eq!(state.gaps_in(1, 9), [(1, 9)]);
        for (first_line, lines) in [(3, 2), (5, 1), (8, 1)] {
            let group = BlameGroup {
                first_line,
                lines,
                commit: 0,
                path: "a.txt".into(),
                original_line: first_line,
                previous: None,
            };
            state.groups.insert(first_line, group);
        }
        assert_eq!(state.gaps_in(1, 9), [(1, 9)], "a group whose commit is not known yet");
        state.commits.push(BlameCommit {
            id: "0123456789abcdef".into(),
            author: "Ann".into(),
            email: "ann@example.com".into(),
            time: 1_700_000_000,
            offset_minutes: 0,
            summary: "Subject".into(),
            boundary: false,
            uncommitted: false,
        });
        assert_eq!(state.gaps_in(1, 9), [(1, 2), (6, 7), (9, 9)]);
        assert_eq!(state.gaps_in(4, 8), [(6, 7)]);
        assert_eq!(state.gaps_in(3, 5), []);
        assert_eq!(state.gaps_in(7, 7), [(7, 7)]);
    }

    #[test]
    fn a_commit_without_a_date_has_no_age() {
        let commit = BlameCommit {
            id: "0123456789abcdef".into(),
            author: "Ann".into(),
            email: "ann@example.com".into(),
            time: 0,
            offset_minutes: 0,
            summary: "Subject".into(),
            boundary: false,
            uncommitted: false,
        };
        let label = label(&commit, &Local::now());
        assert_eq!((label.short_id.as_ref(), label.ago.as_ref()), ("01234567", ""));
        assert_eq!(label.details.as_ref(), "Subject\n\nAnn <ann@example.com>\nNo date");
    }

    #[test]
    fn only_a_comparison_that_was_read_refuses_a_blame() {
        let request = DiffRequest {
            directory: Default::default(),
            path: "a.txt".into(),
            old_path: None,
            kind: DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        assert_eq!(refusal(None, None), Some("Select a file first"));
        assert_eq!(refusal(Some(&request), None), None);
        let untracked = DiffRequest { kind: DiffKind::Untracked, ..request.clone() };
        assert_eq!(refusal(Some(&untracked), None), Some("A new file has no history yet"));
        let mut document = Document::default();
        document.header.is_binary = true;
        assert_eq!(refusal(Some(&request), Some(&document)), Some("A binary file has no lines"));
    }
}
