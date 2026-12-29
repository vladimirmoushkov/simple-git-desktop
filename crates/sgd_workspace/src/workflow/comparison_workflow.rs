//! Port of `Workflow/ComparisonWorkflow.cs`.
//!
//! The selected comparison of one view. Latest request wins: a newer selection drops the older read (its `Task`) and
//! an older result is never shown (the generation). Completed comparisons come from `ComparisonService`'s cache. A
//! refresh that asks for the shown request again keeps the document on screen while its inputs are checked, and
//! replaces it only if they changed. The full files for syntax context are read 250 ms after a document is shown
//! (`load_syntax_context`), so they never compete with the first frame; the patch-text colours show meanwhile.
//!
//! Deviations: documents are read whole (see `ComparisonService`), so there is no partial document, and no `Prefetch`
//! or `Prewarm`, which bridged the start of a Git process. A slow read has no operation with a Cancel on the status row
//! (C#: `Tracker`, which stopped Git): the pane says "Reading changes…" after 150 ms, and another selection takes its
//! place at once. `ExternalAction` is `set_external_action`, set by `HistoryActions`. Events replace the C#
//! `Document`/`Presented`/`DocumentUpdated` notifications; the view keeps the layout, which is a view setting in C# too.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use sgd_model::{Document, Status};

use super::ConflictKind;
use crate::comparison::timings::{self, Field};
use crate::comparison::{ComparisonService, Loaded};
use crate::operations::OperationError;
use crate::shell::ViewState;
use crate::syntax::{self, Tokens};

/// What the comparison shows: a document and the request it answers (C#: `ComparisonDocument`).
#[derive(Clone)]
pub struct ComparisonDocument {
    pub document: Arc<Document>,
    pub request: DiffRequest,
}

impl ComparisonDocument {
    /// The document has rows to draw (complete, not a notice, not empty).
    pub fn has_rows(&self) -> bool {
        let document = &self.document;
        document.status() == Status::Complete
            && document.notice().is_none()
            && document.row_count(sgd_model::Layout::Split) > 0
    }
}

/// How long the last comparison took, for the bench and the log.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    /// Git (and the cache) until the patch lines were in memory, in milliseconds.
    pub read_ms: f64,
    /// Building the rows from the patch.
    pub build_ms: f64,
    pub from_cache: bool,
}

/// C#: the workflow's `PropertyChanged(Document)`, `Presented`, `DocumentUpdated` and failures.
#[derive(Debug, Clone)]
pub enum ComparisonEvent {
    /// The current document was replaced (or cleared). `same_file`: the new one is the same file as the old one (a
    /// refresh or an option change), so the view keeps its viewport.
    DocumentChanged { same_file: bool },
    /// Colours for the current document arrived, or none will come.
    TokensChanged,
    /// The colour read for the current document started.
    ColoursPending,
    /// Returning to an unchanged commit comparison reused it without reading or redrawing.
    Reused { request: DiffRequest },
    /// A request was answered: a new or cached document, or the shown one revalidated unchanged.
    Presented,
    /// Reading or building the comparison failed.
    Failed { request: DiffRequest, message: String },
}

/// The one suggested action for binary and too-large comparisons ("Open externally"): its label and what it does
/// (C#: `ExternalAction`, a `Func<DiffRequest, (string Label, ICommand Command)?>`).
pub type ExternalAction = Rc<dyn Fn(&DiffRequest, &App) -> Option<(SharedString, crate::Handler)>>;

/// The last request as the owner gave it (without the toolbar's options), for Try again and option changes.
#[derive(Clone)]
struct Last {
    git: Git,
    checkout: RepositoryLocation,
    request: DiffRequest,
    head: Option<String>,
}

/// C#: `ComparisonWorkflow`.
pub struct ComparisonWorkflow {
    service: Arc<ComparisonService>,
    state: Entity<ViewState>,
    document: Option<ComparisonDocument>,
    tokens: Option<Arc<Tokens>>,
    request: Option<DiffRequest>,
    conflict: Option<ConflictKind>,
    placeholder: SharedString,
    is_loading: bool,
    /// A read is in flight (also while a refresh revalidates the shown document, which keeps `is_loading` false).
    reading: bool,
    /// The read failed before a document existed (Git's error).
    error: Option<String>,
    ignore_whitespace: bool,
    full_context: bool,
    last: Option<Last>,
    generation: u64,
    task: Option<Task<()>>,
    syntax_task: Option<Task<()>>,
    syntax_busy: bool,
    timings: Timings,
    /// The diagnostic number and start of the request being read (`comparison::timings`; id 0 when they are off).
    request_timing: (u64, Instant),
    external_action: Option<ExternalAction>,
}

impl EventEmitter<ComparisonEvent> for ComparisonWorkflow {}

impl ComparisonWorkflow {
    pub fn new(service: Arc<ComparisonService>, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let placeholder = placeholder.into();
        let state = cx.new(|_| ViewState::new());
        let shown = placeholder.clone();
        state.update(cx, |state, cx| state.show_empty(shown, None, None, cx));
        ComparisonWorkflow {
            service,
            state,
            document: None,
            tokens: None,
            request: None,
            conflict: None,
            placeholder,
            is_loading: false,
            reading: false,
            error: None,
            ignore_whitespace: false,
            full_context: false,
            last: None,
            generation: 0,
            task: None,
            syntax_task: None,
            syntax_busy: false,
            timings: Timings::default(),
            request_timing: (0, Instant::now()),
            external_action: None,
        }
    }

    /// The one suggested action for binary and too-large comparisons ("Open externally"), provided by the shell with the
    /// platform launcher. `None` hides the action. Applies from the next state change.
    pub fn set_external_action(&mut self, action: Option<ExternalAction>) {
        self.external_action = action;
    }

    /// The centered message shown instead of the comparison (no selection, loading, empty, error).
    pub fn state(&self) -> &Entity<ViewState> {
        &self.state
    }

    pub fn document(&self) -> Option<&ComparisonDocument> {
        self.document.as_ref()
    }

    /// The document, where it is the answer to the request (see `is_current`).
    pub fn current_document(&self) -> Option<&Arc<Document>> {
        self.document
            .as_ref()
            .filter(|shown| Some(&shown.request) == self.request.as_ref())
            .map(|shown| &shown.document)
    }

    /// Colours of the current document (patch-text colours first, full-file colours later).
    pub fn tokens(&self) -> Option<&Arc<Tokens>> {
        self.tokens.as_ref()
    }

    /// The request being shown or read (with the toolbar's options).
    pub fn request(&self) -> Option<&DiffRequest> {
        self.request.as_ref()
    }

    /// Where the comparisons shown here come from: the Git, the checkout and its `HEAD`.
    pub fn source(&self) -> Option<(Git, RepositoryLocation, Option<String>)> {
        self.last.as_ref().map(|last| (last.git.clone(), last.checkout.clone(), last.head.clone()))
    }

    /// The shown file's unmerged state (header tag, empty-state text); None for any other comparison.
    pub fn conflict(&self) -> Option<&ConflictKind> {
        self.conflict.as_ref()
    }

    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    /// The checkout of the shown request (for file actions).
    pub fn checkout(&self) -> Option<&RepositoryLocation> {
        self.last.as_ref().map(|last| &last.checkout)
    }

    pub fn ignore_whitespace(&self) -> bool {
        self.ignore_whitespace
    }

    pub fn full_context(&self) -> bool {
        self.full_context
    }

    pub fn last_timings(&self) -> Timings {
        self.timings
    }

    /// Nothing is being read, built or coloured.
    pub fn is_idle(&self) -> bool {
        !self.reading && !self.syntax_busy
    }

    /// A read is in flight (the bench's `loading`).
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    /// The document on screen answers the current request.
    pub fn is_current(&self) -> bool {
        self.document.as_ref().is_some_and(|shown| Some(&shown.request) == self.request.as_ref())
    }

    pub fn with_options(&self, mut request: DiffRequest) -> DiffRequest {
        request.ignore_whitespace = self.ignore_whitespace;
        request.full_context = self.full_context;
        request
    }

    /// True when the current document is a completed comparison for this request.
    pub fn is_showing_completed(&self, request: &DiffRequest) -> bool {
        let request = self.with_options(request.clone());
        self.document
            .as_ref()
            .is_some_and(|shown| shown.request == request && shown.document.status() != Status::Failed)
    }

    /// "Ignore whitespace changes" on the toolbar: the shown file is read again with the new option.
    pub fn set_ignore_whitespace(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.ignore_whitespace != value {
            self.ignore_whitespace = value;
            self.reshow(cx);
        }
    }

    /// "Show the whole file" on the toolbar.
    pub fn set_full_context(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.full_context != value {
            self.full_context = value;
            self.reshow(cx);
        }
    }

    fn reshow(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if let Some(last) = self.last.clone() {
            let conflict = self.conflict.clone();
            self.show(last.git, last.checkout, last.request, last.head, conflict, cx);
        }
    }

    /// Try again (the error state's action).
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.last.clone() {
            self.present_none(cx);
            let conflict = self.conflict.clone();
            self.show(last.git, last.checkout, last.request, last.head, conflict, cx);
        }
    }

    /// Shows the comparison of `request` (C#: `Show`). Reads run in the background; the latest call wins.
    pub fn show(
        &mut self,
        git: Git,
        checkout: RepositoryLocation,
        request: DiffRequest,
        head: Option<String>,
        conflict: Option<ConflictKind>,
        cx: &mut Context<Self>,
    ) {
        self.last =
            Some(Last { git: git.clone(), checkout: checkout.clone(), request: request.clone(), head: head.clone() });
        let request = self.with_options(request);
        let conflict = if request.kind == DiffKind::Conflict { conflict } else { None };
        if self.conflict != conflict {
            self.conflict = conflict;
            cx.notify();
        }
        let same_request = self.request.as_ref() == Some(&request);
        self.generation += 1;
        let generation = self.generation;

        // Returning to an unchanged commit comparison reuses it without reading or redrawing.
        if let Some(shown) = &self.document
            && shown.request == request
            && request.kind == DiffKind::Commit
            && shown.document.status() != Status::Failed
            && self.error.is_none()
        {
            self.task = None;
            self.reading = false;
            if !same_request {
                self.request = Some(request.clone());
                cx.notify();
            }
            if self.is_loading {
                self.is_loading = false;
                cx.notify();
            }
            self.update_state(cx);
            cx.emit(ComparisonEvent::Reused { request });
            return;
        }

        if !same_request {
            self.request = Some(request.clone());
            self.syntax_task = None;
            self.syntax_busy = false;
            cx.notify();
        }
        if self.error.take().is_some() {
            cx.notify();
        }
        // The same file is shown and complete (a refresh): it stays on screen while its inputs are checked. Anything
        // else shows "Reading changes…" after 150 ms.
        let refreshing = self.is_current();
        if !refreshing && !self.is_loading {
            self.is_loading = true;
            cx.notify();
        }
        if !refreshing {
            self.state.update(cx, |state, cx| state.show_loading("Reading changes…", cx));
        }
        self.reading = true;
        let service = self.service.clone();
        let read_request = request.clone();
        let requested = Instant::now();
        let id = timings::next_id();
        self.request_timing = (id, requested);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    service.read_timed(&git, &checkout, &read_request, head.as_deref(), requested, id)
                }))
                .await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| this.finish(generation, request, result, cx)).ok();
        }));
    }

    fn finish(
        &mut self,
        generation: u64,
        request: DiffRequest,
        result: anyhow::Result<Loaded>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.reading = false;
        if self.is_loading {
            self.is_loading = false;
            cx.notify();
        }
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(error) => {
                let message = OperationError::from_error(&error, None).summary;
                self.error = Some(message.clone());
                self.document = None;
                self.tokens = None;
                cx.emit(ComparisonEvent::DocumentChanged { same_file: false });
                cx.emit(ComparisonEvent::Failed { request, message });
                self.update_state(cx);
                cx.notify();
                return;
            }
        };
        let document = loaded.document;
        let (timing_id, requested) = self.request_timing;
        if timing_id != 0 {
            timings::write(
                "rows",
                timing_id,
                &[
                    ("kind", Field::Word(timings::kind_name(request.kind))),
                    ("applied_ms", Field::Number(requested.elapsed().as_secs_f64() * 1000.0)),
                    ("children", Field::Count(loaded.children)),
                ],
            );
        }
        // Revalidated unchanged (C#: the shown document is kept and `Presented` raised): nothing is redrawn.
        if let Some(shown) = &self.document
            && Arc::ptr_eq(&shown.document, &document)
            && shown.request == request
        {
            self.timings.from_cache = loaded.from_cache;
            self.update_state(cx);
            cx.emit(ComparisonEvent::Presented);
            return;
        }
        self.timings = Timings { read_ms: loaded.read_ms, build_ms: document.build_ms, from_cache: loaded.from_cache };
        if document.status() == Status::Failed {
            let message = document.error.clone().unwrap_or_default();
            cx.emit(ComparisonEvent::Failed { request: request.clone(), message });
        }
        let same_file = self.document.as_ref().is_some_and(|shown| same_file(&shown.request, &request));
        let shown = ComparisonDocument { document: document.clone(), request: request.clone() };
        let has_rows = shown.has_rows();
        self.document = Some(shown);
        self.tokens = loaded.tokens;
        cx.emit(ComparisonEvent::DocumentChanged { same_file });
        if has_rows {
            self.load_syntax_context(document, request, cx);
        }
        self.update_state(cx);
        cx.emit(ComparisonEvent::Presented);
        cx.notify();
    }

    /// Reads both sides' full files on a worker, 250 ms after the document is shown, so the colours have full-file
    /// context; the patch-text colours show until then (a selection that moves on before then reads nothing).
    fn load_syntax_context(&mut self, document: Arc<Document>, request: DiffRequest, cx: &mut Context<Self>) {
        self.syntax_task = None;
        self.syntax_busy = false;
        if !syntax::supports(&request.path) && !request.old_path.as_deref().is_some_and(syntax::supports) {
            return;
        }
        let Some(last) = self.last.clone() else { return };
        self.syntax_busy = true;
        cx.emit(ComparisonEvent::ColoursPending);
        let generation = self.generation;
        let (timing_id, _) = self.request_timing;
        let shown_at = Instant::now();
        let children_before = Git::comparison_children();
        self.syntax_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let parsed = document.clone();
            let git = last.git;
            let checkout = last.checkout;
            let tokens = cx
                .background_spawn(crate::threading::caught(async move {
                    // Both sides at once, as the C# app reads them.
                    let (old, new) = std::thread::scope(|scope| {
                        let old = (request.kind != DiffKind::Untracked)
                            .then(|| scope.spawn(|| git.side_text(&checkout, &request, false).ok().flatten()));
                        let new = git.side_text(&checkout, &request, true).ok().flatten();
                        // A panic of the second thread is passed on: it is not "no text on the old side".
                        let old = old.and_then(|handle| match handle.join() {
                            Ok(text) => text,
                            Err(panic) => std::panic::resume_unwind(panic),
                        });
                        (old, new)
                    });
                    syntax::colour(&parsed, &request.path, request.old_path.as_deref(), old.as_deref(), new.as_deref())
                }))
                .await;
            // Colours that could not be made leave the text plain (the same as colours that do not exist); the error is
            // logged: the comparison itself is not in doubt.
            let tokens = tokens
                .inspect_err(|error| log::error!("colouring the comparison failed: {}", error.detail()))
                .ok()
                .flatten();
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.syntax_busy = false;
                let superseded = this.generation != generation
                    && !this.document.as_ref().is_some_and(|shown| Arc::ptr_eq(&shown.document, &document));
                if timing_id != 0 {
                    timings::write(
                        "colour",
                        timing_id,
                        &[
                            ("colour_ms", Field::Number(shown_at.elapsed().as_secs_f64() * 1000.0)),
                            ("children", Field::Count(Git::comparison_children().saturating_sub(children_before))),
                            ("superseded", Field::Flag(superseded)),
                        ],
                    );
                }
                if superseded {
                    return;
                }
                if let Some(tokens) = tokens {
                    this.tokens = Some(Arc::new(tokens));
                }
                cx.emit(ComparisonEvent::TokensChanged);
            })
            .ok();
        }));
    }

    /// Clears the comparison and drops any read (C#: `Clear`).
    pub fn clear(&mut self, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) {
        let placeholder = placeholder.into();
        self.generation += 1;
        self.task = None;
        self.reading = false;
        self.last = None;
        if self.request.take().is_some() || self.conflict.take().is_some() || self.error.take().is_some() {
            cx.notify();
        }
        self.present_none(cx);
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
        let shown = self.placeholder.clone();
        self.state.update(cx, |state, cx| state.show_empty(shown, None, None, cx));
    }

    /// Leaving the view: an unfinished read is dropped; a completed comparison stays for the return.
    pub fn suspend(&mut self, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) {
        if self.document.is_some() && !self.is_loading {
            return;
        }
        self.clear(placeholder, cx);
    }

    fn present_none(&mut self, cx: &mut Context<Self>) {
        self.syntax_task = None;
        self.syntax_busy = false;
        if self.is_loading {
            self.is_loading = false;
            cx.notify();
        }
        if self.document.take().is_some() {
            self.tokens = None;
            cx.emit(ComparisonEvent::DocumentChanged { same_file: false });
            cx.notify();
        }
    }

    fn retry_handler(&self, cx: &mut Context<Self>) -> crate::Handler {
        let this = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            this.update(cx, |this, cx| this.retry(cx)).ok();
        })
    }

    /// Maps the shown document to the centered message (or none when rows are shown). C#: `UpdateState`.
    fn update_state(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.request.clone() else {
            let placeholder = self.placeholder.clone();
            self.state.update(cx, |state, cx| state.show_empty(placeholder, None, None, cx));
            return;
        };
        if let Some(error) = &self.error {
            let message = format!("Unable to load this comparison. {error}");
            let retry = self.retry_handler(cx);
            self.state.update(cx, |state, cx| state.show_error(message, Some("Try again".into()), Some(retry), cx));
            return;
        }
        let Some(shown) = self.document.clone().filter(|shown| shown.request == request) else {
            if self.is_loading {
                self.state.update(cx, |state, cx| state.show_loading("Reading changes…", cx));
            }
            return;
        };
        let document = &shown.document;
        // (a bare repository has no file to open)
        let is_bare = self.checkout().is_some_and(|checkout| checkout.is_bare);
        let external = self.external_action.clone().filter(|_| !is_bare).and_then(|action| action(&request, cx));
        let (external_label, external_run) = match external {
            Some((label, run)) => (Some(label), Some(run)),
            None => (None, None),
        };
        match document.status() {
            Status::Failed => {
                let summary = document
                    .error
                    .as_deref()
                    .map(|error| OperationError::from_text(error, None).summary)
                    .unwrap_or_default();
                let message = if summary.is_empty() {
                    "Unable to load this comparison".to_string()
                } else {
                    format!("Unable to load this comparison. {summary}")
                };
                let retry = self.retry_handler(cx);
                self.state.update(cx, |state, cx| state.show_error(message, Some("Try again".into()), Some(retry), cx));
            }
            Status::TooLarge => {
                let message = format!(
                    "This comparison is too large to show here (more than {} lines).",
                    super::change_selection::group(sgd_model::MAX_SOURCE_ROWS)
                );
                self.state.update(cx, |state, cx| state.show_empty(message, external_label, external_run, cx));
            }
            Status::Complete => {
                let binary = document.header.is_binary || document.message.as_deref() == Some("Binary file changed");
                let empty = document.row_count(sgd_model::Layout::Split) == 0;
                if let Some(conflict) = self.conflict.as_ref().filter(|_| empty && !binary) {
                    // A conflicted file with no textual difference from this side: name the conflict and what to do.
                    let text = conflict.empty_text.clone();
                    self.state.update(cx, |state, cx| state.show_empty(text, None, None, cx));
                } else if let Some(notice) = document.notice() {
                    let (label, run) = if binary { (external_label, external_run) } else { (None, None) };
                    self.state.update(cx, |state, cx| state.show_empty(notice, label, run, cx));
                } else if empty {
                    let text = if request.ignore_whitespace {
                        "No changes with whitespace ignored"
                    } else {
                        "No textual changes"
                    };
                    self.state.update(cx, |state, cx| state.show_empty(text, None, None, cx));
                } else {
                    self.state.update(cx, |state, cx| state.show_content(cx));
                }
            }
        }
    }
}

fn same_file(a: &DiffRequest, b: &DiffRequest) -> bool {
    a.kind == b.kind && a.path == b.path && a.directory == b.directory && a.commit == b.commit && a.parent == b.parent
}
