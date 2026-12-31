//! A whole file shown in place of the comparison (blame, and a match of "Find in files"). It is read and built on a
//! worker; the latest request wins, and a request that is replaced or closed is cancelled.

use crate::syntax::{self, Tokens};
use crate::threading::caught;
use gpui::{AppContext as _, Context, EventEmitter, SharedString, Task};
use sgd_core::{Cancel, CancelOnDrop, FileText, Git, PatchLine, PatchLineKind, PatchText, RepositoryLocation};
use sgd_model::{Document, MAX_SOURCE_ROWS, Status, TAB_SIZE};
use std::ops::Range;
use std::sync::Arc;

/// Which file, as of when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    pub path: String,
    /// The commit (a full id) whose file is shown; None: the working folder's.
    pub commit: Option<String>,
    /// The line to bring into view, from 1.
    pub line: Option<u32>,
}

#[derive(Clone, Default)]
pub enum FileState {
    #[default]
    Closed,
    Loading,
    /// Every line of the file, as rows that did not change.
    Shown {
        document: Arc<Document>,
        /// The text the rows were made of (tabs are not yet spaces).
        text: Arc<str>,
        tokens: Option<Arc<Tokens>>,
    },
    /// Why there are no lines: said in the middle of the view.
    Message(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileViewEvent {
    /// Another state: the lines, or why there are none.
    Changed,
    /// The colours of the shown lines are there.
    Coloured,
}

const BINARY: &str = "This is a binary file: it has no lines to show.";
const TOO_LARGE: &str = "This file is too large to show here.";
const MISSING: &str = "The file is not there any more.";
const NOT_A_FILE: &str = "This is not a file.";
const EMPTY: &str = "This file is empty.";

#[derive(Default)]
pub struct FileView {
    request: Option<FileRequest>,
    state: FileState,
    generation: u64,
    cancel: Option<CancelOnDrop>,
    task: Option<Task<()>>,
    colours: Option<Task<()>>,
}

impl EventEmitter<FileViewEvent> for FileView {}

/// The document that has every line of `text` once, unchanged, with its number.
pub fn whole_file_document(text: &str) -> Document {
    if text.split_inclusive('\n').nth(MAX_SOURCE_ROWS).is_some() {
        let mut document = Document::default();
        document.status = Some(Status::TooLarge);
        return document;
    }
    // (one text for all the lines, each behind a space: the builder takes the first character for the patch's mark)
    let mut all = String::with_capacity(text.len() + text.len() / 16);
    let parts: Vec<Range<usize>> = text
        .split_inclusive('\n')
        .map(|line| {
            let start = all.len();
            all.push(' ');
            all.push_str(line.strip_suffix('\n').unwrap_or(line));
            start..all.len()
        })
        .collect();
    let all = Arc::new(all);
    let lines: Vec<PatchLine> = parts
        .into_iter()
        .zip(1u32..)
        .map(|(part, number)| PatchLine {
            text: PatchText::part(&all, part),
            kind: PatchLineKind::Context,
            old_line: Some(number),
            new_line: Some(number),
        })
        .collect();
    Document::build(&lines, MAX_SOURCE_ROWS)
}

/// Where `marks` are in the rows of [`whole_file_document`], by row: the row, the first column and the column after
/// the last one. A mark is a line (from 1) and a range of bytes in it, the line taken without its "\n".
pub fn mark_columns(text: &str, marks: &[(u32, Range<usize>)]) -> Vec<(usize, usize, usize)> {
    let mut sorted: Vec<&(u32, Range<usize>)> =
        marks.iter().filter(|(line, range)| *line > 0 && range.start < range.end).collect();
    sorted.sort_by_key(|(line, range)| (*line, range.start, range.end));
    let mut lines = text.split_inclusive('\n').zip(1u32..);
    let mut found = Vec::with_capacity(sorted.len());
    let mut rest = sorted.as_slice();
    while let Some(&&(number, _)) = rest.first() {
        let (here, after) = rest.split_at(rest.partition_point(|mark| mark.0 == number));
        rest = after;
        let Some((line, _)) = lines.find(|(_, at)| *at == number) else { break };
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        // (one pass along the line, however many marks it has)
        let mut ends: Vec<usize> = here.iter().flat_map(|(_, range)| [range.start, range.end]).collect();
        ends.sort_unstable();
        ends.dedup();
        let columns = columns_at(line, &ends);
        let column = |at: usize| columns[ends.partition_point(|end| *end < at)];
        for (_, range) in here {
            let (from, to) = (column(range.start), column(range.end));
            if from < to {
                found.push((number as usize - 1, from, to));
            }
        }
    }
    found
}

/// The column of each of the ascending byte offsets, counted as the rows are: a character a column, a tab to the next
/// stop. An offset inside a character has its column; one past the end has the column after the line.
fn columns_at(line: &str, offsets: &[usize]) -> Vec<usize> {
    let mut columns = Vec::with_capacity(offsets.len());
    let mut column = 0;
    for (byte, character) in line.char_indices() {
        while offsets.get(columns.len()).is_some_and(|offset| *offset < byte + character.len_utf8()) {
            columns.push(column);
        }
        column += if character == '\t' { TAB_SIZE - column % TAB_SIZE } else { 1 };
    }
    columns.resize(offsets.len(), column);
    columns
}

/// What a worker makes of the bytes.
enum Built {
    Lines(Arc<Document>, Arc<str>),
    Message(SharedString),
}

fn built(bytes: Vec<u8>) -> Built {
    if bytes.is_empty() {
        return Built::Message(EMPTY.into());
    }
    let text: Arc<str> = match String::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into(),
    };
    let document = whole_file_document(&text);
    match document.status() {
        Status::Complete => Built::Lines(Arc::new(document), text),
        _ => Built::Message(TOO_LARGE.into()),
    }
}

impl FileView {
    pub fn state(&self) -> &FileState {
        &self.state
    }

    /// What is shown or being read; None while closed.
    pub fn request(&self) -> Option<&FileRequest> {
        self.request.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state, FileState::Loading)
    }

    fn begin(&mut self, request: FileRequest, cx: &mut Context<Self>) -> (u64, Cancel) {
        self.generation += 1;
        self.request = Some(request);
        self.state = FileState::Loading;
        self.colours = None;
        let cancel = Cancel::new();
        self.cancel = Some(CancelOnDrop(cancel.clone()));
        cx.emit(FileViewEvent::Changed);
        cx.notify();
        (self.generation, cancel)
    }

    /// Reads the file and shows it.
    pub fn open(&mut self, git: Git, location: RepositoryLocation, request: FileRequest, cx: &mut Context<Self>) {
        let (generation, cancel) = self.begin(request.clone(), cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(caught(async move {
                    let read = git.file_text(&location, &request.path, request.commit.as_deref(), &cancel);
                    match read {
                        Ok(FileText::Text(bytes)) => built(bytes),
                        Ok(FileText::Binary) => Built::Message(BINARY.into()),
                        Ok(FileText::TooLarge) => Built::Message(TOO_LARGE.into()),
                        Ok(FileText::Missing) => Built::Message(MISSING.into()),
                        Ok(FileText::NotAFile) => Built::Message(NOT_A_FILE.into()),
                        Err(error) => Built::Message(format!("{error:#}").into()),
                    }
                }))
                .await;
            this.update(cx, |this, cx| this.arrive(generation, read, cx)).ok();
        }));
    }

    /// Names the file whose text comes by [`FileView::show_bytes`].
    pub fn expect(&mut self, request: FileRequest, cx: &mut Context<Self>) {
        self.begin(request, cx);
        self.task = None;
    }

    /// Says in the middle of the view why the lines of the named file are not there.
    pub fn show_message(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.generation += 1;
        self.task = None;
        self.colours = None;
        self.state = FileState::Message(message);
        cx.emit(FileViewEvent::Changed);
        cx.notify();
    }

    /// Shows a text that was read already (the text that was blamed). Lines of the same file as of the same commit stay
    /// until the new ones are there, and for good where nothing in them changed.
    pub fn show_bytes(&mut self, request: FileRequest, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let same = self.request.as_ref().is_some_and(|now| now.path == request.path && now.commit == request.commit);
        let shown = match &self.state {
            FileState::Shown { text, .. } if same => Some(text.clone()),
            _ => None,
        };
        let generation = if shown.is_some() {
            self.generation += 1;
            self.generation
        } else {
            self.begin(request, cx).0
        };
        self.task = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(caught(async move {
                    let made = built(bytes);
                    let unchanged = matches!((&made, &shown), (Built::Lines(_, new), Some(old)) if new == old);
                    (made, unchanged)
                }))
                .await;
            this.update(cx, |this, cx| match read {
                Ok((_, true)) => this.stays(generation, cx),
                Ok((made, false)) => this.arrive(generation, Ok(made), cx),
                Err(error) => this.arrive(generation, Err(error), cx),
            })
            .ok();
        }));
    }

    /// The lines that are shown are the new ones too. (Their colours may have been on the way.)
    fn stays(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation == self.generation
            && let FileState::Shown { document, text, tokens: None } = &self.state
        {
            let (document, text) = (document.clone(), text.clone());
            self.colour(document, text, cx);
        }
    }

    fn arrive(
        &mut self,
        generation: u64,
        read: Result<Built, crate::threading::InternalError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        match read {
            Ok(Built::Lines(document, text)) => {
                self.state = FileState::Shown { document: document.clone(), text: text.clone(), tokens: None };
                self.colour(document, text, cx);
            }
            Ok(Built::Message(message)) => self.state = FileState::Message(message),
            Err(error) => self.state = FileState::Message(error.to_string().into()),
        }
        cx.emit(FileViewEvent::Changed);
        cx.notify();
    }

    fn colour(&mut self, document: Arc<Document>, text: Arc<str>, cx: &mut Context<Self>) {
        let Some(path) = self.request.as_ref().map(|request| request.path.clone()) else { return };
        if !syntax::supports(&path) {
            return;
        }
        let generation = self.generation;
        self.colours = Some(cx.spawn(async move |this, cx| {
            let coloured = document.clone();
            let tokens = cx
                .background_spawn(caught(async move { syntax::colour(&coloured, &path, None, None, Some(&text)) }))
                .await
                .inspect_err(|error| log::error!("colouring a file failed: {}", error.detail()))
                .ok()
                .flatten();
            this.update(cx, |this, cx| {
                if generation == this.generation
                    && let Some(made) = tokens
                    && let FileState::Shown { tokens, .. } = &mut this.state
                {
                    *tokens = Some(Arc::new(made));
                    cx.emit(FileViewEvent::Coloured);
                }
            })
            .ok();
        }));
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.request.is_none() {
            return;
        }
        self.generation += 1;
        self.request = None;
        self.state = FileState::Closed;
        self.cancel = None;
        self.task = None;
        self.colours = None;
        cx.emit(FileViewEvent::Changed);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_is_a_row_with_its_number() {
        let document = whole_file_document("one\r\n\ttwo\n\nfour");
        assert_eq!(document.status(), Status::Complete);
        let rows: Vec<(u32, String)> = (0..document.source_count() as u32)
            .map(|id| (document.row(id).new_line(), document.row(id).text().to_string()))
            .collect();
        assert_eq!(rows, [(1, "one".into()), (2, "    two".into()), (3, String::new()), (4, "four".into())]);
        assert!(document.notice().is_none());
        assert_eq!(whole_file_document("").source_count(), 0);
    }

    #[test]
    fn a_mark_is_at_the_columns_the_row_shows() {
        // "a<tab>bc", CR LF; "ä<tab>x"; a last line without its end
        let text = "a\tbc\r\n\u{e4}\tx\nlast";
        let marks = [
            (3, 0..4),
            (1, 2..4),
            (1, 0..1),
            (2, 3..4),
            (2, 1..2),
            // past the end of the line, nothing, no such lines
            (1, 4..9),
            (1, 2..2),
            (0, 0..1),
            (9, 0..1),
        ];
        assert_eq!(mark_columns(text, &marks), [(0, 0, 1), (0, 4, 6), (1, 0, 1), (1, 4, 5), (2, 0, 4)]);
        let document = whole_file_document(text);
        assert_eq!(&document.row(0).text()[4..6], "bc");
    }
}
