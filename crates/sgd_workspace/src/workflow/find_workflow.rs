//! The page "Find in files": the question, the search of the working folder with its results as they come, and what is
//! folded and selected in them. New in the Rust edition; no C# file. The design is `docs/DESIGN.md`, "Find in files".
//!
//! One read at a time: a new question ends the one before it, and so does closing the checkout. What was found stays
//! while the checkout is open, so that a person who goes elsewhere finds the page as it was.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{
    BadPattern, Cancel, Git, GrepContent, GrepFile, GrepLimits, GrepLine, GrepPlace, GrepRequest, GrepSummary, Linked,
    PatternKind, RepositoryLocation,
};

use super::WorkspaceSession;
use super::history_actions::{path_from_top, path_in};
use crate::operations::{OperationError, OperationHandle, OperationOptions, OperationTracker};
use crate::shell::ViewState;
use crate::threading::unless_cancelled;

/// How long the field waits after a change before it searches.
pub const FIND_DELAY: Duration = Duration::from_millis(250);

const SEARCHING: &str = "Searching files…";
const TOO_MANY: &str = "The first 5,000 lines: search for something longer or in one folder";
const DIGIT: &str = "\\d means the letter d here, as in Git. For a digit write [0-9].";
const NO_DIGIT: &str = "\\D means the letter D here, as in Git. For what is not a digit write [^0-9].";
/// How many files are taken over at once.
const BATCH: usize = 256;

/// What the person asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindQuestion {
    pub text: String,
    /// A folder or a file, from the top of the checkout; empty for everything.
    pub folder: String,
    pub match_case: bool,
    pub whole_words: bool,
    /// Git's extended regular expressions.
    pub regex: bool,
    /// Also the files that are not tracked and not ignored.
    pub new_files: bool,
}

impl Default for FindQuestion {
    fn default() -> Self {
        FindQuestion {
            text: String::new(),
            folder: String::new(),
            match_case: false,
            whole_words: false,
            regex: false,
            new_files: true,
        }
    }
}

/// The commit a bare repository is searched in: it has no files on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindCommit {
    pub id: String,
    /// Empty where only the id is known.
    pub subject: String,
}

impl FindCommit {
    fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    /// "In commit 1a2b3c4d · Fix the thing".
    pub fn caption(&self) -> String {
        match self.subject.is_empty() {
            true => format!("In commit {}", self.short_id()),
            false => format!("In commit {} · {}", self.short_id(), self.subject),
        }
    }
}

impl FindQuestion {
    /// What to say under the field about a part of a pattern that most people mean otherwise than Git does.
    pub fn hint(&self) -> Option<&'static str> {
        if !self.regex {
            return None;
        }
        let mut characters = self.text.chars();
        while let Some(character) = characters.next() {
            if character == '\\' {
                match characters.next() {
                    Some('d') => return Some(DIGIT),
                    Some('D') => return Some(NO_DIGIT),
                    _ => {}
                }
            }
        }
        None
    }

    /// `folder`: as [`folder_in`] gives it.
    fn request(&self, folder: String, commit: Option<&FindCommit>) -> GrepRequest {
        GrepRequest {
            pattern: self.text.clone(),
            kind: if self.regex { PatternKind::Extended } else { PatternKind::Plain },
            ignore_case: !self.match_case,
            whole_words: self.whole_words,
            place: match commit {
                Some(commit) => GrepPlace::Commit(commit.id.clone()),
                None => GrepPlace::Checkout { new_files: self.new_files },
            },
            paths: if folder.is_empty() { Vec::new() } else { vec![folder] },
            limits: GrepLimits::default(),
        }
    }
}

/// A file with matches.
#[derive(Debug, Clone)]
pub struct FoundFile {
    /// From the top of the checkout.
    pub path: String,
    /// The name is text; a name that is not cannot be opened or copied by `path`.
    pub path_is_text: bool,
    /// Empty for a binary file, which matches somewhere.
    pub lines: Vec<GrepLine>,
    pub binary: bool,
    /// The file has more matching lines than are listed.
    pub cut: bool,
    pub folded: bool,
}

/// A row of the list: a file, or a line of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindRow {
    File(usize),
    Line(usize, usize),
}

/// What the chosen line is shown in, beside the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundView {
    File,
    /// Who last changed each line of the file.
    Blame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindEvent {
    /// The page opened or closed.
    PageChanged,
    /// Rows came or went, or a file was folded.
    RowsChanged,
    /// A line was chosen to be shown beside the list ([`FindWorkflow::shown_in`]).
    Shown,
    /// "Blame" was chosen, which takes the keyboard. (Found again it is `Shown`, as any other.)
    Blamed,
    /// The same question was asked again, and what was selected has been found again.
    FoundAgain,
    /// The command was used: the field takes the keyboard.
    Asked,
}

/// The token of the walk: cancelled with its operation, and when the read is dropped.
struct Walk {
    token: Cancel,
    _link: Option<Linked>,
}

impl Drop for Walk {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

struct Read {
    operation: Option<OperationHandle>,
    _task: Task<()>,
}

/// A row by what it shows, to find it in another answer: a file's path, and the number of one of its lines.
type RowName = (String, Option<u64>);

pub struct FindWorkflow {
    session: Option<Rc<WorkspaceSession>>,
    operations: Entity<OperationTracker>,
    /// What the list shows instead of rows.
    state: Entity<ViewState>,
    open: bool,
    question: FindQuestion,
    /// Some in a bare repository: what is searched.
    commit: Option<FindCommit>,
    /// The question the rows answer.
    asked: Option<FindQuestion>,
    files: Vec<FoundFile>,
    rows: Vec<FindRow>,
    selected: Option<FindRow>,
    shown: Option<(usize, usize)>,
    shown_in: FoundView,
    lines: usize,
    summary: SharedString,
    notes: Vec<SharedString>,
    /// The paths of the files the person folded, for when the same question is asked again.
    folded: HashSet<String>,
    /// The row to select again once it has been found, and what its line was shown in beside the list.
    wanted: Option<(RowName, Option<FoundView>)>,
    read: Option<Read>,
    delay: Option<Task<()>>,
    generation: u64,
    /// A search was ended before it was done (the page was hidden): it runs again when the page is shown.
    interrupted: bool,
}

impl EventEmitter<FindEvent> for FindWorkflow {}

impl FindWorkflow {
    pub(crate) fn new(operations: Entity<OperationTracker>, cx: &mut Context<Self>) -> Self {
        FindWorkflow {
            session: None,
            operations,
            state: cx.new(|_| ViewState::new()),
            open: false,
            question: FindQuestion::default(),
            commit: None,
            asked: None,
            files: Vec::new(),
            rows: Vec::new(),
            selected: None,
            shown: None,
            shown_in: FoundView::File,
            lines: 0,
            summary: SharedString::default(),
            notes: Vec::new(),
            folded: HashSet::new(),
            wanted: None,
            read: None,
            delay: None,
            generation: 0,
            interrupted: false,
        }
    }

    // ------------------------------------------------------------------ state for the views

    pub fn state(&self) -> &Entity<ViewState> {
        &self.state
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn question(&self) -> &FindQuestion {
        &self.question
    }

    /// Where the found files are read from, for the view of a whole file.
    pub fn source(&self) -> Option<(Git, RepositoryLocation)> {
        self.session.as_ref().map(|session| (session.git.clone(), session.location.clone()))
    }

    pub fn commit(&self) -> Option<&FindCommit> {
        self.commit.as_ref()
    }

    /// The path of a found file on the disk, as Copy path gives it; none where the commit is searched.
    pub fn full_path(&self, path: &str) -> Option<String> {
        let root = self.session.as_ref()?.location.worktree_path.as_ref()?;
        Some(path_in(root, &root.join(path))?.display().to_string())
    }

    pub fn files(&self) -> &[FoundFile] {
        &self.files
    }

    pub fn rows(&self) -> &[FindRow] {
        &self.rows
    }

    pub fn selected(&self) -> Option<FindRow> {
        self.selected
    }

    /// The row the selection is in.
    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected?;
        self.rows.iter().position(|row| *row == selected)
    }

    /// The file and the line shown beside the list.
    pub fn shown(&self) -> Option<(&FoundFile, &GrepLine)> {
        let (file, line) = self.shown?;
        let file = self.files.get(file)?;
        Some((file, file.lines.get(line)?))
    }

    pub fn shown_in(&self) -> FoundView {
        self.shown_in
    }

    /// Above the list: what was found, or that the search goes on.
    pub fn summary(&self) -> &SharedString {
        &self.summary
    }

    /// What was left out of the search, in sentences.
    pub fn notes(&self) -> &[SharedString] {
        &self.notes
    }

    pub fn is_searching(&self) -> bool {
        self.read.is_some()
    }

    /// Nothing is being read and nothing waits to be (tests, self-checks).
    pub fn is_idle(&self) -> bool {
        self.read.is_none() && self.delay.is_none()
    }

    // ------------------------------------------------------------------ opening, leaving

    /// A checkout opened or closed (None): for another one the page closes and nothing of the previous one stays.
    pub fn opened(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        let same = match (&self.session, &session) {
            (Some(old), Some(new)) => old.location.git_directory == new.location.git_directory,
            _ => false,
        };
        if !same {
            self.close(cx);
            self.clear_results(cx);
            self.asked = None;
            self.interrupted = false;
            self.folded.clear();
            self.commit = None;
            self.question = FindQuestion::default();
        }
        self.session = session;
    }

    /// Opens the page with the last question of this checkout, and what it found. `commit`: what a bare repository,
    /// which has no working folder, is searched in.
    pub fn open(&mut self, commit: Option<FindCommit>, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let bare = session.location.worktree_path.is_none();
        if bare && commit.is_none() {
            return;
        }
        let commit = commit.filter(|_| bare);
        if self.commit != commit {
            // (what was found is of another commit)
            self.commit = commit;
            self.interrupted = self.asked.is_some() || self.interrupted;
        }
        if !self.open {
            self.open = true;
            cx.emit(FindEvent::PageChanged);
            cx.notify();
        }
        cx.emit(FindEvent::Asked);
        if std::mem::take(&mut self.interrupted) || self.asked.is_none() && !self.question.text.is_empty() {
            self.search(cx);
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.interrupt(cx);
        cx.emit(FindEvent::PageChanged);
        cx.notify();
    }

    /// The page is shown (again), or the checkout was refreshed: `by_person` for F5, which searches anew.
    pub fn enter(&mut self, session: Rc<WorkspaceSession>, by_person: bool, cx: &mut Context<Self>) {
        self.session = Some(session);
        if !self.open {
            return;
        }
        cx.notify();
        if std::mem::take(&mut self.interrupted) || by_person && self.asked.is_some() {
            self.search(cx);
        }
    }

    /// As `enter`, while another page covers this one.
    pub fn refreshed_while_hidden(&mut self, session: Rc<WorkspaceSession>) {
        self.session = Some(session);
    }

    /// The page is hidden: a search that runs ends, and runs again when the page is shown. What was found stays.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.interrupt(cx);
        }
    }

    // ------------------------------------------------------------------ the question

    /// The pattern. It is one line: a line feed that was pasted becomes a blank.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = one_line(text);
        if self.question.text == text {
            return;
        }
        self.question.text = text;
        self.wait(cx);
    }

    pub fn set_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        let folder = one_line(folder);
        if self.question.folder == folder {
            return;
        }
        self.question.folder = folder;
        self.wait(cx);
    }

    pub fn set_match_case(&mut self, value: bool, cx: &mut Context<Self>) {
        self.question.match_case = value;
        self.search(cx);
    }

    pub fn set_whole_words(&mut self, value: bool, cx: &mut Context<Self>) {
        self.question.whole_words = value;
        self.search(cx);
    }

    pub fn set_regex(&mut self, value: bool, cx: &mut Context<Self>) {
        self.question.regex = value;
        self.search(cx);
    }

    pub fn set_new_files(&mut self, value: bool, cx: &mut Context<Self>) {
        self.question.new_files = value;
        self.search(cx);
    }

    /// Searches after a pause in the typing.
    fn wait(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.question.text.is_empty() {
            self.search(cx);
            return;
        }
        let generation = self.generation;
        self.delay = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIND_DELAY).await;
            this.update(cx, |this, cx| {
                if generation == this.generation {
                    this.search(cx);
                }
            })
            .ok();
        }));
    }

    // ------------------------------------------------------------------ the search

    /// Searches now (Enter), and ends the search before.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let again = self.asked.as_ref() == Some(&self.question);
        let is_shown = match (self.selected, self.shown) {
            (Some(FindRow::Line(file, line)), Some(shown)) => shown == (file, line),
            // (the blame of a file's own row, at the first line that was found)
            (Some(FindRow::File(file)), Some(shown)) => shown == (file, 0) && self.shown_in == FoundView::Blame,
            _ => false,
        };
        let wanted = self.selected_name().map(|name| (name, is_shown.then_some(self.shown_in)));
        self.end(true, cx);
        self.delay = None;
        self.generation += 1;
        self.interrupted = false;
        self.clear_results(cx);
        self.asked = None;
        if !again {
            self.folded.clear();
        }
        self.wanted = wanted.filter(|_| again);
        let Some(session) = self.session.clone() else { return };
        let searchable = session.location.worktree_path.is_some() || self.commit.is_some();
        if !self.open || !searchable || self.question.text.is_empty() {
            return;
        }
        self.asked = Some(self.question.clone());
        let Some(folder) = folder_in(session.location.worktree_path.as_deref(), &self.question.folder) else {
            // (it is outside the checkout)
            let message = self.nothing_found(&GrepSummary::default());
            self.state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
            return;
        };
        let generation = self.generation;
        self.summary = "Searching…".into();
        self.state.update(cx, |state, cx| state.show_loading(SEARCHING, cx));
        let operation =
            self.operations.update(cx, |tracker, cx| tracker.start(SEARCHING, OperationOptions::READ, cx)).ok();
        let link = operation.as_ref().map(|operation| operation.cancel().child());
        let token = link.as_ref().map_or_else(Cancel::new, |link| link.token().clone());
        let walk = Walk { token, _link: link };
        let cancel = walk.token.clone();
        let person = operation.as_ref().map(|operation| operation.cancel().clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        let request = self.question.request(folder, self.commit.as_ref());
        let (sender, receiver) = mpsc::unbounded::<GrepFile>();
        let work = cx.background_spawn(crate::threading::guarded_read(async move {
            git.grep(&location, &request, &cancel, &mut |file| {
                // (nobody listens any more when the search was replaced)
                sender.unbounded_send(file).ok();
            })
        }));
        let task = cx.spawn(async move |this, cx| {
            let _walk = walk;
            let mut receiver = receiver.ready_chunks(BATCH);
            while let Some(files) = receiver.next().await {
                let listening = this.update(cx, |this, cx| {
                    if generation == this.generation {
                        this.append(files, cx);
                    }
                });
                if listening.is_err() {
                    return;
                }
            }
            let outcome = unless_cancelled(work, person).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation == this.generation {
                    this.finish(outcome, cx);
                }
            })
            .ok();
        });
        self.read = Some(Read { operation, _task: task });
    }

    fn append(&mut self, files: Vec<GrepFile>, cx: &mut Context<Self>) {
        let was_wanted = self.wanted.is_some();
        for file in files {
            let index = self.files.len();
            let (lines, binary) = match file.content {
                GrepContent::Lines(lines) => (lines, false),
                GrepContent::Binary => (Vec::new(), true),
            };
            self.lines += lines.len();
            let folded = self.folded.contains(&file.path);
            self.rows.push(FindRow::File(index));
            if !folded {
                self.rows.extend((0..lines.len()).map(|line| FindRow::Line(index, line)));
            }
            if let Some(((path, number), shown)) = &self.wanted
                && *path == file.path
            {
                let line = number.and_then(|number| lines.iter().position(|line| line.number == number));
                // (a folded file hides its lines: its own row stands for them)
                self.selected = match line {
                    Some(line) if !folded => Some(FindRow::Line(index, line)),
                    Some(_) => Some(FindRow::File(index)),
                    None => number.is_none().then_some(FindRow::File(index)),
                };
                if let Some(view) = *shown {
                    let line = if number.is_none() { (!lines.is_empty()).then_some(0) } else { line };
                    self.shown = line.map(|line| (index, line));
                    self.shown_in = view;
                }
                self.wanted = None;
            }
            let path = file.path;
            self.files.push(FoundFile { path, path_is_text: file.path_is_text, lines, binary, cut: file.cut, folded });
        }
        self.summary = format!("Searching… {}", self.counted()).into();
        self.state.update(cx, |state, cx| state.show_content(cx));
        cx.emit(FindEvent::RowsChanged);
        if was_wanted && self.selected.is_some() {
            cx.emit(FindEvent::FoundAgain);
            if self.shown.is_some() {
                cx.emit(FindEvent::Shown);
            }
        }
        cx.notify();
    }

    fn finish(&mut self, outcome: Option<anyhow::Result<GrepSummary>>, cx: &mut Context<Self>) {
        let operation = self.read.take().and_then(|read| read.operation);
        cx.notify();
        match outcome {
            Some(Ok(summary)) => {
                self.complete(operation, false, cx);
                self.summary = match (summary.stopped_at_limit, self.files.is_empty()) {
                    (true, _) => TOO_MANY.into(),
                    (false, true) => SharedString::default(),
                    (false, false) => {
                        let counted = self.counted();
                        counted.strip_prefix("more").map_or(counted.clone(), |rest| format!("More{rest}")).into()
                    }
                };
                self.notes = left_out(&summary).into_iter().map(SharedString::from).collect();
                if self.files.is_empty() {
                    let message = self.nothing_found(&summary);
                    self.notes.clear();
                    self.state.update(cx, |state, cx| state.show_empty(message, None, None, cx));
                } else {
                    self.state.update(cx, |state, cx| state.show_content(cx));
                }
            }
            None => self.cancelled(operation, cx),
            Some(Err(error)) if sgd_core::is_cancelled(&error) => self.cancelled(operation, cx),
            Some(Err(error)) => {
                self.summary = SharedString::default();
                let message = match about_the_pattern(&error) {
                    // (nothing failed: the person goes on typing)
                    Some(message) => {
                        self.complete(operation, false, cx);
                        message
                    }
                    None => {
                        let reason = OperationError::from_error(&error, None).summary;
                        if let Some(operation) = operation {
                            self.operations.update(cx, |tracker, cx| tracker.fail_with(operation.id(), &error, cx));
                        }
                        format!("Unable to search in files. {reason}")
                    }
                };
                self.state.update(cx, |state, cx| state.show_error(message, None, None, cx));
            }
        }
    }

    fn cancelled(&mut self, operation: Option<OperationHandle>, cx: &mut Context<Self>) {
        self.complete(operation, true, cx);
        if self.files.is_empty() {
            self.summary = SharedString::default();
            let this = cx.entity().downgrade();
            let again: crate::Handler = Rc::new(move |_, cx| {
                this.update(cx, |this, cx| this.search(cx)).ok();
            });
            self.state.update(cx, |state, cx| {
                state.show_empty("Searching was cancelled", Some("Try again".into()), Some(again), cx)
            });
        } else {
            self.summary = format!("Cancelled after {}", self.counted()).into();
        }
    }

    /// What has been found, in words.
    fn counted(&self) -> String {
        let binary = self.files.iter().filter(|file| file.binary).count();
        let cut = self.files.iter().any(|file| file.cut);
        counted(self.lines, cut, self.files.len() - binary, binary)
    }

    fn nothing_found(&self, summary: &GrepSummary) -> String {
        let question = self.asked.as_ref().unwrap_or(&self.question);
        let folder = question.folder.trim();
        let mut message = if summary.files_searched == 0 && !folder.is_empty() {
            format!("There is no file to search in “{folder}”.")
        } else {
            format!("No file has “{}”.", question.text)
        };
        for sentence in left_out(summary) {
            message.push(' ');
            message.push_str(&sentence);
        }
        if summary.submodules > 0 {
            let were = if summary.submodules == 1 { "was" } else { "were" };
            message.push_str(&format!(
                " {} {were} not searched.",
                how_many(summary.submodules, "submodule", "submodules")
            ));
        }
        if self.commit.is_none() {
            message.push(' ');
            message.push_str(if question.new_files {
                "Ignored files are not searched."
            } else {
                "New files are not searched."
            });
        }
        message
    }

    /// The page is hidden or closed while it reads: the search runs again when it is shown.
    fn interrupt(&mut self, cx: &mut Context<Self>) {
        if self.read.is_none() && self.delay.is_none() {
            return;
        }
        self.end(true, cx);
        self.delay = None;
        self.generation += 1;
        self.clear_results(cx);
        self.asked = None;
        self.interrupted = true;
    }

    fn end(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        if let Some(read) = self.read.take() {
            self.complete(read.operation, cancelled, cx);
        }
    }

    fn complete(&mut self, operation: Option<OperationHandle>, cancelled: bool, cx: &mut Context<Self>) {
        let Some(operation) = operation else { return };
        self.operations.update(cx, |tracker, cx| {
            if cancelled {
                tracker.cancelled(operation.id(), cx);
            } else {
                tracker.complete(operation.id(), None, Vec::new(), cx);
            }
        });
    }

    fn clear_results(&mut self, cx: &mut Context<Self>) {
        self.files.clear();
        self.rows.clear();
        self.selected = None;
        self.shown = None;
        self.lines = 0;
        self.summary = SharedString::default();
        self.notes.clear();
        self.wanted = None;
        self.state.update(cx, |state, cx| state.show_content(cx));
        cx.emit(FindEvent::RowsChanged);
    }

    // ------------------------------------------------------------------ the list

    fn selected_name(&self) -> Option<RowName> {
        let (file, line) = match self.selected? {
            FindRow::File(file) => (self.files.get(file)?, None),
            FindRow::Line(file, line) => {
                let file = self.files.get(file)?;
                (file, Some(file.lines.get(line)?.number))
            }
        };
        Some((file.path.clone(), line))
    }

    pub fn select(&mut self, row: FindRow, cx: &mut Context<Self>) {
        if self.selected != Some(row) && self.rows.contains(&row) {
            self.selected = Some(row);
            cx.notify();
        }
    }

    /// Selects the row at `index` of the list.
    pub fn select_at(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index).copied() {
            self.select(row, cx);
        }
    }

    /// Enter or a click: a line is shown beside the list, a file is folded or unfolded.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        match self.selected {
            Some(FindRow::Line(file, line)) => {
                self.shown = Some((file, line));
                self.shown_in = FoundView::File;
                cx.emit(FindEvent::Shown);
                cx.notify();
            }
            Some(FindRow::File(file)) => {
                let folded = !self.files[file].folded;
                self.set_folded(file, folded, cx);
            }
            None => {}
        }
    }

    /// "Blame" of the selected row: who changed the file's lines is shown beside the list, at the row's line or, for a
    /// file's row, at the first one that was found in it.
    pub fn blame(&mut self, cx: &mut Context<Self>) {
        let (file, line) = match self.selected {
            Some(FindRow::Line(file, line)) => (file, line),
            Some(FindRow::File(file)) if !self.files[file].lines.is_empty() => (file, 0),
            _ => return,
        };
        self.shown = Some((file, line));
        self.shown_in = FoundView::Blame;
        cx.emit(FindEvent::Blamed);
        cx.notify();
    }

    /// Left: the file of the selection is folded and selected. Right: it is unfolded, and from an unfolded file's row the
    /// selection goes to its first line.
    pub fn fold(&mut self, folded: bool, cx: &mut Context<Self>) {
        let Some(row) = self.selected else { return };
        let file = match row {
            FindRow::File(file) | FindRow::Line(file, _) => file,
        };
        if folded {
            self.selected = Some(FindRow::File(file));
            self.set_folded(file, true, cx);
        } else if self.files[file].folded {
            self.set_folded(file, false, cx);
        } else if row == FindRow::File(file) && !self.files[file].lines.is_empty() {
            let next = self.selected_index().map_or(0, |at| at + 1);
            self.select_at(next, cx);
        }
    }

    fn set_folded(&mut self, file: usize, folded: bool, cx: &mut Context<Self>) {
        let entry = &mut self.files[file];
        // (a binary file has no lines to hide)
        if entry.folded == folded || entry.lines.is_empty() {
            cx.notify();
            return;
        }
        entry.folded = folded;
        if folded {
            self.folded.insert(entry.path.clone());
        } else {
            self.folded.remove(&entry.path);
        }
        self.rows = self
            .files
            .iter()
            .enumerate()
            .flat_map(|(index, file)| {
                let lines = if file.folded { 0 } else { file.lines.len() };
                std::iter::once(FindRow::File(index)).chain((0..lines).map(move |line| FindRow::Line(index, line)))
            })
            .collect();
        cx.emit(FindEvent::RowsChanged);
        cx.notify();
    }
}

fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// `1234567` as `1,234,567`.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn how_many(number: usize, one: &str, many: &str) -> String {
    format!("{} {}", grouped(number), if number == 1 { one } else { many })
}

/// `cut`: a file has more lines than are listed. Of a binary file no lines are known.
fn counted(lines: usize, cut: bool, files: usize, binary: usize) -> String {
    let more = if cut { "more than " } else { "" };
    let found = format!("{more}{} in {}", how_many(lines, "line", "lines"), how_many(files, "file", "files"));
    let binaries = how_many(binary, "binary file", "binary files");
    match (files, binary) {
        (_, 0) => found,
        (0, _) => binaries,
        _ => format!("{found}, and {binaries}"),
    }
}

/// What the engine says about a pattern it does not take; None where the error is about something else.
fn about_the_pattern(error: &anyhow::Error) -> Option<String> {
    if let Some(bad) = error.downcast_ref::<BadPattern>() {
        return Some(match bad.at {
            Some(at) => format!("At character {}: {}", at + 1, bad.message),
            None => bad.message.clone(),
        });
    }
    let refused = sgd_core::unsupported(error)?;
    (refused.operation == sgd_core::PATTERN_REFUSED).then(|| refused.to_string())
}

/// The folder or file that a person wrote, from the top of the checkout with `/`; empty for everything, None where it is
/// outside. A full path is taken as well, and a `/` at the start is the top.
fn folder_in(checkout: Option<&Path>, typed: &str) -> Option<String> {
    let typed = typed.trim();
    let is_full = Path::new(typed).is_absolute();
    let from_top = checkout.filter(|_| is_full).and_then(|checkout| path_from_top(checkout, Path::new(typed)));
    if is_full && from_top.is_none() && cfg!(windows) {
        return None;
    }
    let written = from_top.unwrap_or_else(|| typed.to_string());
    let written = if cfg!(windows) { written.replace('\\', "/") } else { written };
    let mut parts = Vec::new();
    for part in written.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    // (with a `/` at its end it is a folder, and no file)
    let folder = parts.join("/");
    Some(if written.ends_with('/') && !folder.is_empty() { folder + "/" } else { folder })
}

/// What a search did not look at, in sentences.
fn left_out(summary: &GrepSummary) -> Vec<String> {
    let mut sentences = Vec::new();
    if summary.outside_checkout > 0 {
        sentences.push(format!(
            "{} outside the sparse checkout (or marked skip-worktree) {} not searched.",
            how_many(summary.outside_checkout, "file", "files"),
            if summary.outside_checkout == 1 { "was" } else { "were" }
        ));
    }
    let unread = summary.unread.len() + summary.unread_more;
    if let Some(first) = summary.unread.first() {
        let others = match unread - 1 {
            0 => String::new(),
            more => format!(" and {} more", grouped(more)),
        };
        sentences.push(format!("Not read: {} ({}){others}.", first.path, first.reason));
    }
    sentences
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_said_in_words() {
        assert_eq!(counted(1, false, 1, 0), "1 line in 1 file");
        assert_eq!(counted(38, false, 12, 0), "38 lines in 12 files");
        assert_eq!(counted(0, false, 0, 1), "1 binary file");
        assert_eq!(counted(1000, true, 2, 3), "more than 1,000 lines in 2 files, and 3 binary files");
        assert_eq!(grouped(5000), "5,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn a_hint_is_given_for_a_digit_only_in_a_regular_expression() {
        let question = |text: &str, regex: bool| FindQuestion { text: text.into(), regex, ..Default::default() };
        assert_eq!(question("a\\d+", true).hint(), Some(DIGIT));
        assert_eq!(question("\\D", true).hint(), Some(NO_DIGIT));
        assert_eq!(question("\\\\d", true).hint(), None, "a backslash and a d");
        assert_eq!(question("a\\d+", false).hint(), None);
        assert_eq!(question("\\.", true).hint(), None);
    }

    #[test]
    fn the_question_is_asked_of_the_engine() {
        let question = FindQuestion { text: "foo".into(), folder: "elsewhere".into(), ..Default::default() };
        let request = question.request("src".into(), None);
        assert!(request.ignore_case, "case does not matter until asked for");
        assert_eq!(request.kind, PatternKind::Plain);
        assert_eq!(request.place, GrepPlace::Checkout { new_files: true });
        assert_eq!(request.paths, ["src"]);
    }

    #[test]
    fn a_folder_is_taken_as_a_person_writes_it() {
        let checkout = std::env::temp_dir().join("sgd-find-folder");
        let inside = |typed: &str| folder_in(Some(&checkout), typed);
        for (typed, folder) in [
            ("", ""),
            ("  ", ""),
            (".", ""),
            ("/", ""),
            ("./src/", "src/"),
            ("/src//deep", "src/deep"),
            ("src/../docs", "docs"),
            ("sp ace/é", "sp ace/é"),
        ] {
            assert_eq!(inside(typed).as_deref(), Some(folder), "{typed}");
        }
        for outside in ["..", "../src", "src/../.."] {
            assert_eq!(inside(outside), None, "{outside}");
        }
        assert_eq!(inside(&checkout.display().to_string()).as_deref(), Some(""));
        assert_eq!(inside(&checkout.join("src").join("deep").display().to_string()).as_deref(), Some("src/deep"));
        assert_eq!(folder_in(None, "/src").as_deref(), Some("src"), "a bare repository");
        if cfg!(windows) {
            assert_eq!(inside(r"src\deep\").as_deref(), Some("src/deep/"));
            assert_eq!(inside(r"C:\no such place"), None);
        }
    }

    #[test]
    fn a_pattern_is_one_line() {
        assert_eq!(one_line("a\r\nb\nc"), "a b c");
    }
}
