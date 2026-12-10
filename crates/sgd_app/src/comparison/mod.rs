//! The comparison pane: header (file name, folder, +/- counts), toolbar and the drawn diff (Split and Unified).
//! Ports `Desktop/Views/ComparisonPane.axaml`, `Desktop/Controls/DiffView.cs` and `Workspace/Comparison/*`.
//!
//! Owner: the diff agent. The shell only calls the public API below (`init`, `new`, `show`, `clear`, `set_layout`,
//! `focus`, `next_change`, `previous_change`) and subscribes to `ComparisonEvent`; keep those signatures stable.

#![allow(clippy::too_many_arguments)]

mod icons;
mod load;
mod syntax;
mod view;

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, Render, SharedString,
    Subscription, Task, Window, canvas, div, prelude::*, px,
};
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use sgd_model::{Document, Status};
use ui::Tooltip;

pub use self::view::ViewProbe;
use self::view::{DiffEvent, DiffView};
use crate::palette::Palette;

pub use sgd_model::Layout;

/// Emitted when a requested diff is on screen, for the timing trace.
#[derive(Debug, Clone)]
pub enum ComparisonEvent {
    /// The first rows of `request` were drawn (or, for a notice such as "Binary file changed", the notice; `rows`
    /// is 0 then).
    Shown { request: DiffRequest, rows: usize },
    /// The first painted frame that draws rows of the complete document, like the C# DiffView's `CompleteRendered`
    /// (syntax colours refine the rows later and are not waited for). Documents are built whole here, so it comes
    /// from the same frame as `Shown`, right after it. Notices emit it right after their `Shown`.
    Complete { request: DiffRequest },
    /// The scroll position of the rows changed (wheel, thumb, keys, layout switch); emitted after the painted frame.
    ViewportChanged,
    /// Reading or building the diff failed.
    Failed { request: DiffRequest, message: String },
}

/// How long the last comparison took, for the bench and the demo's log.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    /// Git (and the cache) until the patch lines were in memory, in milliseconds.
    pub read_ms: f64,
    /// Building the rows from the patch.
    pub build_ms: f64,
    pub from_cache: bool,
    pub rows: usize,
}

const CODE_FONT: &[u8] = include_bytes!("../../../../src/SimpleGit.Desktop/Assets/Fonts/JetBrainsMono-Regular.ttf");
const CODE_FONT_BOLD: &[u8] = include_bytes!("../../../../src/SimpleGit.Desktop/Assets/Fonts/JetBrainsMono-Bold.ttf");

/// Registers JetBrains Mono, the code font (call once at start, before the first window is drawn).
pub fn init(cx: &mut App) {
    if let Err(error) = cx.text_system().add_fonts(vec![Cow::Borrowed(CODE_FONT), Cow::Borrowed(CODE_FONT_BOLD)]) {
        log::error!("could not register the code font: {error}");
    }
}

/// What the body shows.
enum Body {
    Rows,
    Message(String, Option<&'static str>),
}

pub struct ComparisonPane {
    git: Git,
    diff: Entity<DiffView>,
    /// The request as the shell gave it (without the toolbar's options) and its checkout.
    last: Option<(RepositoryLocation, DiffRequest)>,
    /// The request being shown or read (with the toolbar's options).
    request: Option<DiffRequest>,
    /// The document on screen and the request it answers.
    document: Option<(Arc<Document>, DiffRequest)>,
    loading: bool,
    /// Loading for more than 150 ms: say so instead of showing the old rows.
    show_loading: bool,
    error: Option<String>,
    layout: Layout,
    ignore_whitespace: bool,
    full_context: bool,
    generation: u64,
    cache: Arc<Mutex<load::Cache>>,
    task: Option<Task<()>>,
    syntax_task: Option<Task<()>>,
    /// Colours are being read or parsed.
    syntax_busy: bool,
    timings: Timings,
    /// A notice or message state that must report `Shown` once it is on screen.
    pending_shown: Option<(DiffRequest, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComparisonEvent> for ComparisonPane {}

/// See `ComparisonPane::probe`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PaneProbe {
    pub document: usize,
    pub loading: bool,
    pub rows: Option<usize>,
    pub view: ViewProbe,
}

impl Focusable for ComparisonPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.read(cx).focus_handle(cx)
    }
}

impl ComparisonPane {
    pub fn new(git: Git, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(DiffView::new);
        let subscription = cx.subscribe(&diff, |this, _diff, event: &DiffEvent, cx| match event {
            DiffEvent::Viewport => cx.notify(),
            DiffEvent::FirstRows { rows } => {
                if let Some((_, request)) = &this.document {
                    cx.emit(ComparisonEvent::Shown { request: request.clone(), rows: *rows });
                }
            }
            DiffEvent::Complete => {
                if let Some((_, request)) = &this.document {
                    cx.emit(ComparisonEvent::Complete { request: request.clone() });
                }
            }
            DiffEvent::ViewportChanged => cx.emit(ComparisonEvent::ViewportChanged),
        });
        ComparisonPane {
            git,
            diff,
            last: None,
            request: None,
            document: None,
            loading: false,
            show_loading: false,
            error: None,
            layout: Layout::Split,
            ignore_whitespace: false,
            full_context: false,
            generation: 0,
            cache: Arc::new(Mutex::new(load::Cache::default())),
            task: None,
            syntax_task: None,
            syntax_busy: false,
            timings: Timings::default(),
            pending_shown: None,
            _subscriptions: vec![subscription],
        }
    }

    /// For the bench (read-only): the shown document's identity (0 for none), whether a read is running, and the
    /// view's geometry.
    pub fn probe(&self, cx: &App) -> PaneProbe {
        PaneProbe {
            document: self.document.as_ref().map_or(0, |(doc, _)| Arc::as_ptr(doc) as usize),
            loading: self.loading,
            rows: self.document_rows(),
            view: self.diff.read(cx).probe(),
        }
    }

    /// The bench's `document` event fields (C#: `BenchDriver.WriteDocument`).
    pub fn document_info(&self) -> Option<serde_json::Value> {
        let (doc, request) = self.document.as_ref()?;
        Some(serde_json::json!({
            "path": request.path,
            "rows": doc.row_count(Layout::Split),
            "unifiedRows": doc.row_count(Layout::Unified),
            "additions": doc.additions,
            "removals": doc.removals,
            "maxColumns": doc.max_columns,
            "buildMs": (doc.build_ms * 10.0).round() / 10.0,
            "estimatedMb": (doc.estimated_bytes as f64 / 1048576.0 * 10.0).round() / 10.0,
            "status": format!("{:?}", doc.status()),
        }))
    }

    /// Scrolls the diff (the bench's programmatic steps).
    pub fn scroll_to(&mut self, y: f32, x: Option<f32>, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.scroll_to(y, x, cx));
    }

    /// Nothing is being read, built or coloured.
    pub fn is_idle(&self) -> bool {
        !self.loading && !self.syntax_busy
    }

    /// The row count of the rows on screen (None while there are no rows, e.g. a notice).
    pub fn document_rows(&self) -> Option<usize> {
        if self.error.is_some() {
            return None;
        }
        let (doc, _) = self.document.as_ref()?;
        (doc.status() == Status::Complete && doc.notice().is_none() && doc.row_count(self.layout) > 0)
            .then(|| doc.row_count(self.layout))
    }

    /// Shows the diff for `request`. Reads run in the background; the latest call wins.
    pub fn show(&mut self, location: RepositoryLocation, request: DiffRequest, cx: &mut Context<Self>) {
        self.last = Some((location, request));
        self.load(cx);
    }

    /// Nothing selected: the empty state.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.last = None;
        self.request = None;
        self.document = None;
        self.loading = false;
        self.show_loading = false;
        self.error = None;
        self.task = None;
        self.syntax_task = None;
        self.syntax_busy = false;
        self.diff.update(cx, |diff, cx| diff.set_document(None, false, cx));
        cx.notify();
    }

    /// The layout (Unified, Split, Stacked), shared with the settings by the shell.
    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        self.diff.update(cx, |diff, cx| diff.set_layout(layout, cx));
        cx.notify();
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    pub fn last_timings(&self) -> Timings {
        self.timings
    }

    /// Moves keyboard focus to the diff (F6 pane focus).
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.diff.read(cx).focus_handle(cx), cx);
    }

    pub fn next_change(&mut self, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.next_change(cx));
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.previous_change(cx));
    }

    fn with_options(&self, mut request: DiffRequest) -> DiffRequest {
        request.ignore_whitespace = self.ignore_whitespace;
        request.full_context = self.full_context;
        request
    }

    /// Reads the comparison of the last request with the current options (latest request wins).
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some((location, request)) = self.last.clone() else { return };
        let request = self.with_options(request);
        // The same request again (a refresh revalidating the shown file) keeps its colouring going.
        let same_request = self.request.as_ref() == Some(&request);
        self.generation += 1;
        let generation = self.generation;
        self.request = Some(request.clone());
        self.error = None;

        // Returning to an unchanged commit comparison reuses it without reading or redrawing.
        if let Some((_, shown)) = &self.document
            && shown == &request
            && request.kind == DiffKind::Commit
        {
            self.loading = false;
            self.show_loading = false;
            self.task = None;
            let rows = self.document.as_ref().map_or(0, |(doc, _)| doc.row_count(self.layout));
            self.pending_shown = Some((request, rows));
            cx.notify();
            return;
        }

        self.loading = true;
        self.show_loading = false;
        if !same_request {
            self.syntax_task = None;
            self.syntax_busy = false;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            this.update(cx, |this, cx| {
                if this.generation == generation && this.loading {
                    this.show_loading = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();

        let git = self.git.clone();
        let cache = self.cache.clone();
        let read_request = request.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { load::read(&git, &location, &read_request, &cache) }).await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| this.finish(generation, request, result, cx)).ok();
        }));
        cx.notify();
    }

    fn finish(
        &mut self,
        generation: u64,
        request: DiffRequest,
        result: anyhow::Result<load::Loaded>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        self.show_loading = false;
        match result {
            Err(error) => {
                let message = error.to_string();
                self.error = Some(message.clone());
                self.document = None;
                self.diff.update(cx, |diff, cx| diff.set_document(None, false, cx));
                cx.emit(ComparisonEvent::Failed { request, message });
            }
            Ok(loaded) => {
                let doc = loaded.doc;
                // Revalidated unchanged (C#: the shown document is kept and `Presented` raised): nothing is redrawn.
                if self.error.is_none()
                    && let Some((shown, shown_request)) = &self.document
                    && Arc::ptr_eq(shown, &doc)
                    && shown_request == &request
                {
                    self.timings.from_cache = loaded.from_cache;
                    cx.notify();
                    return;
                }
                self.timings = Timings {
                    read_ms: loaded.read_ms,
                    build_ms: doc.build_ms,
                    from_cache: loaded.from_cache,
                    rows: doc.row_count(self.layout),
                };
                if doc.status() == Status::Failed {
                    let message = doc.error.clone().unwrap_or_default();
                    self.error = Some(message.clone());
                    cx.emit(ComparisonEvent::Failed { request: request.clone(), message });
                }
                let same_file = self.document.as_ref().is_some_and(|(_, shown)| same_file(shown, &request));
                let has_rows =
                    doc.status() == Status::Complete && doc.row_count(self.layout) > 0 && doc.notice().is_none();
                self.document = Some((doc.clone(), request.clone()));
                if has_rows {
                    self.diff.update(cx, |diff, cx| diff.set_document(Some(doc.clone()), same_file, cx));
                    if let Some(tokens) = loaded.tokens {
                        self.diff.update(cx, |diff, cx| diff.set_tokens(&doc, tokens, cx));
                    }
                    self.diff.update(cx, |diff, cx| diff.set_layout(self.layout, cx));
                    self.start_syntax(doc, request, cx);
                } else {
                    self.diff.update(cx, |diff, cx| diff.set_document(None, false, cx));
                    if self.error.is_none() {
                        self.pending_shown = Some((request, 0));
                    }
                }
            }
        }
        cx.notify();
    }

    /// Colours for the rows, a moment after the plain text is shown (the full sides are read and parsed in the
    /// background; a selection that moves on before then reads nothing).
    fn start_syntax(&mut self, doc: Arc<Document>, request: DiffRequest, cx: &mut Context<Self>) {
        self.syntax_task = None;
        self.syntax_busy = false;
        if !syntax::supports(&request.path) && !request.old_path.as_deref().is_some_and(syntax::supports) {
            return;
        }
        let Some((location, _)) = self.last.clone() else { return };
        self.syntax_busy = true;
        self.diff.update(cx, |diff, cx| diff.set_colours_pending(true, cx));
        let git = self.git.clone();
        self.syntax_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let parsed = doc.clone();
            let tokens = cx
                .background_spawn(async move {
                    // Both sides at once, as the C# app reads them.
                    let (old, new) = std::thread::scope(|scope| {
                        let old = (request.kind != DiffKind::Untracked)
                            .then(|| scope.spawn(|| git.side_text(&location, &request, false).ok().flatten()));
                        let new = git.side_text(&location, &request, true).ok().flatten();
                        (old.and_then(|h| h.join().ok().flatten()), new)
                    });
                    syntax::colour(&parsed, &request.path, request.old_path.as_deref(), old.as_deref(), new.as_deref())
                })
                .await;
            sgd_workspace::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.syntax_busy = false;
                this.diff.update(cx, |diff, cx| match tokens {
                    Some(tokens) => diff.set_tokens(&doc, Arc::new(tokens), cx),
                    None => diff.set_colours_pending(false, cx),
                });
            })
            .ok();
        }));
    }

    fn body(&self, cx: &App) -> Body {
        let request = self.request.as_ref();
        if request.is_none() {
            return Body::Message("Select a file to see its changes".into(), None);
        }
        if self.show_loading {
            return Body::Message("Reading changes…".into(), None);
        }
        if let Some(error) = &self.error {
            return Body::Message(format!("Unable to load this comparison. {}", summarize(error)), Some("Try again"));
        }
        let Some((doc, shown)) = &self.document else {
            // Still reading the first comparison: nothing to say yet.
            return Body::Message(String::new(), None);
        };
        let request = request.unwrap();
        if shown != request {
            // The old rows stay until the new ones arrive (a re-read, or a selection that is still loading).
            return if self.diff.read(cx).has_rows() { Body::Rows } else { Body::Message(String::new(), None) };
        }
        match doc.status() {
            Status::TooLarge => Body::Message(
                format!(
                    "This comparison is too large to show here (more than {} lines).",
                    group(sgd_model::MAX_SOURCE_ROWS as u32)
                ),
                None,
            ),
            Status::Failed => Body::Message(
                format!("Unable to load this comparison. {}", summarize(doc.error.as_deref().unwrap_or(""))),
                Some("Try again"),
            ),
            Status::Complete => {
                if let Some(notice) = doc.notice() {
                    Body::Message(notice, None)
                } else if doc.row_count(self.layout) == 0 {
                    Body::Message(
                        if request.ignore_whitespace {
                            "No changes with whitespace ignored"
                        } else {
                            "No textual changes"
                        }
                        .into(),
                        None,
                    )
                } else {
                    Body::Rows
                }
            }
        }
    }
}

fn same_file(a: &DiffRequest, b: &DiffRequest) -> bool {
    a.kind == b.kind && a.path == b.path && a.directory == b.directory && a.commit == b.commit && a.parent == b.parent
}

/// The first line of Git's message, trimmed.
fn summarize(error: &str) -> String {
    error.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("").to_string()
}

fn group(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "src/Orchard/File.cs" → ("File.cs", "src/Orchard").
fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(slash) => (&path[slash + 1..], &path[..slash]),
        None => (path, ""),
    }
}

impl Render for ComparisonPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let body = self.body(cx);
        // `Shown` for notices (and for a reused comparison whose rows are already on screen) is signalled from a
        // marker element's paint, so that it fires after the frame that shows it, as for rows.
        let marker = self.pending_shown.take().map(|(request, rows)| {
            let entity = cx.entity();
            canvas(
                |_, _, _| (),
                move |_, _, _, cx| {
                    cx.defer(move |cx| {
                        entity.update(cx, |_, cx| {
                            cx.emit(ComparisonEvent::Shown { request: request.clone(), rows });
                            cx.emit(ComparisonEvent::Complete { request });
                        })
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let _ = window;

        let header = self.render_header(&palette, cx);
        let content = match body {
            Body::Rows => {
                div().flex_1().min_h_0().relative().child(self.diff.clone()).children(marker).into_any_element()
            }
            Body::Message(text, action) => {
                let mut column = div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().text_size(px(13.0)).text_color(palette.text_muted).child(text));
                if let Some(label) = action {
                    column = column.child(
                        div()
                            .id("retry")
                            .px(px(12.0))
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(palette.line_strong)
                            .text_size(px(13.0))
                            .text_color(palette.text)
                            .cursor_pointer()
                            .hover(|style| style.bg(palette.row_hover))
                            .child(label)
                            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.load(cx))),
                    );
                }
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(column)
                    .children(marker)
                    .into_any_element()
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.surface_bg)
            .text_color(palette.text)
            .child(header)
            .child(div().h(px(1.0)).w_full().bg(palette.line))
            .child(content)
    }
}

impl ComparisonPane {
    fn render_header(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = *palette;
        let request = self.request.clone();
        let document = self
            .document
            .as_ref()
            .filter(|(_, shown)| Some(shown) == request.as_ref() || request.is_none())
            .map(|(doc, _)| doc.clone());
        let counted = document.as_ref().filter(|doc| doc.status() != Status::TooLarge);

        let mut left = div().flex().items_center().min_w_0().overflow_hidden().gap(px(0.0));
        if let Some(request) = &request {
            let (name, directory) = split_path(&request.path);
            let title: String = match &request.old_path {
                Some(old) if old != &request.path => {
                    let (old_name, old_directory) = split_path(old);
                    if old_directory == directory {
                        format!("{old_name} → {name}")
                    } else {
                        format!("{old} → {name}")
                    }
                }
                _ => name.to_string(),
            };
            left = left
                .child(
                    div()
                        .min_w(px(40.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_size(px(13.0))
                        .child(title),
                )
                .child(
                    div()
                        .min_w(px(40.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .ml(px(8.0))
                        .text_size(px(13.0))
                        .text_color(palette.text_muted)
                        .child(directory.to_string()),
                );
            if let Some(doc) = counted {
                if doc.additions > 0 {
                    left = left.child(
                        div()
                            .flex_none()
                            .ml(px(14.0))
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(palette.diff_added_mark)
                            .child(format!("+{}", group(doc.additions))),
                    );
                }
                if doc.removals > 0 {
                    left = left.child(
                        div()
                            .flex_none()
                            .ml(px(6.0))
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(palette.diff_removed_mark)
                            .child(format!("−{}", group(doc.removals))),
                    );
                }
                if let Some(state) = doc.state_label() {
                    left = left.child(
                        div()
                            .flex_none()
                            .ml(px(10.0))
                            .h(px(16.0))
                            .px(px(5.0))
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(palette.line_strong)
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .child(state),
                    );
                }
            }
        }

        let (current, total, can_previous, can_next) = {
            let diff = self.diff.read(cx);
            let (current, total) = diff.change_position();
            (current, total, diff.can_go_previous(), diff.can_go_next())
        };
        let position = if total == 0 {
            String::new()
        } else if current == 0 {
            format!("– / {}", group(total as u32))
        } else {
            format!("{} / {}", group(current as u32), group(total as u32))
        };

        let segment = |id: &'static str, icon: &'static str, layout: Layout, tip: &'static str| {
            let checked = self.layout == layout;
            div()
                .id(id)
                .w(px(28.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .when(checked, |d| d.bg(palette.surface_bg))
                .when(!checked, |d| d.hover(|s| s.bg(palette.row_hover)))
                .child(icons::icon(icon, if checked { palette.accent } else { palette.text_muted }, 15.0))
                .tooltip(Tooltip::text(tip))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.set_layout(layout, cx);
                }))
        };
        let toggle = |id: &'static str, icon: &'static str, checked: bool, tip: &'static str| {
            div()
                .id(id)
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .when(checked, |d| d.bg(palette.accent_soft))
                .when(!checked, |d| d.hover(|s| s.bg(palette.row_hover)))
                .child(icons::icon(icon, if checked { palette.accent } else { palette.text_muted }, 15.0))
                .tooltip(Tooltip::text(tip))
        };
        let button = |id: &'static str, icon: &'static str, enabled: bool, tip: &'static str| {
            let color: Hsla = if enabled { palette.text_muted } else { palette.text_disabled };
            div()
                .id(id)
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(palette.row_hover)))
                .child(icons::icon(icon, color, 15.0))
                .tooltip(Tooltip::text(tip))
        };

        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .mr(px(6.0))
                    .p(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.panel_alt_bg)
                    .child(segment(
                        "unified",
                        icons::UNIFIED,
                        Layout::Unified,
                        "Unified: one column, removed lines above added lines",
                    ))
                    .child(segment(
                        "split",
                        icons::SPLIT,
                        Layout::Split,
                        "Side by side: before on the left, after on the right",
                    ))
                    .child(segment("stacked", icons::STACKED, Layout::Stacked, "Stacked: before above, after below")),
            )
            .child(
                toggle("whitespace", icons::WHITESPACE, self.ignore_whitespace, "Ignore whitespace changes").on_click(
                    cx.listener(|this, _: &ClickEvent, _window, cx| {
                        this.ignore_whitespace = !this.ignore_whitespace;
                        this.load(cx);
                    }),
                ),
            )
            .child(toggle("fullcontext", icons::FULL_CONTEXT, self.full_context, "Show the whole file").on_click(
                cx.listener(|this, _: &ClickEvent, _window, cx| {
                    this.full_context = !this.full_context;
                    this.load(cx);
                }),
            ))
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(6.0)).bg(palette.line))
            .child(
                button("previous", icons::ARROW_UP, can_previous, "Previous change")
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.previous_change(cx))),
            )
            .child(
                div()
                    .min_w(px(36.0))
                    .mx(px(2.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(SharedString::from(position)),
            )
            .child(
                button("next", icons::ARROW_DOWN, can_next, "Next change")
                    .relative()
                    .child(crate::kit::probe("diff:next"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.next_change(cx))),
            )
            .child(button("more", icons::MORE, true, "More actions for this file"));

        div()
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl(px(14.0))
            .pr(px(6.0))
            .child(left)
            .child(toolbar)
    }
}
