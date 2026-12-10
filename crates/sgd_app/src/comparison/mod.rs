//! The comparison pane: header (file name, folder, +/- counts), toolbar and the drawn diff (Split and Unified). Ports
//! `Desktop/Views/ComparisonPane.axaml` and `Desktop/Controls/DiffView.cs`; it draws a `ComparisonWorkflow`
//! (`sgd_workspace`), which reads, caches and colours the comparison.
//!
//! The pane binds: the workflow's events set the drawn document and its colours, and its `ViewState` gives the centered
//! message. The layout (Unified, Split, Stacked) is the view's own setting, as in C#.

#![allow(clippy::too_many_arguments)]

mod icons;
mod view;

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, Render, SharedString,
    Subscription, Window, canvas, div, prelude::*, px,
};
use sgd_core::DiffRequest;
use sgd_model::Status;
use sgd_workspace::workflow::{ComparisonEvent as WorkflowEvent, ComparisonWorkflow};
use ui::Tooltip;

pub use self::view::ViewProbe;
use self::view::{DiffEvent, DiffView};
use crate::palette::Palette;

pub use sgd_model::Layout;
pub use sgd_workspace::workflow::Timings;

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
    Message(SharedString, Option<(SharedString, sgd_workspace::Handler)>),
}

pub struct ComparisonPane {
    workflow: Entity<ComparisonWorkflow>,
    diff: Entity<DiffView>,
    layout: Layout,
    /// A notice, an error or a reused comparison that must report `Shown` once it is on screen.
    pending_shown: Option<(DiffRequest, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComparisonEvent> for ComparisonPane {}

/// See `ComparisonPane::probe`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PaneProbe {
    /// The shown document's identity (0 for none).
    pub document: usize,
    /// A read is running (a new document, or the shown one revalidated by a refresh).
    pub loading: bool,
    /// A new document is being read (not a revalidation of the shown one).
    pub replacing: bool,
    pub rows: Option<usize>,
    pub view: ViewProbe,
}

impl Focusable for ComparisonPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.read(cx).focus_handle(cx)
    }
}

impl ComparisonPane {
    pub fn new(workflow: Entity<ComparisonWorkflow>, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(DiffView::new);
        let subscriptions = vec![
            cx.subscribe(&diff, |this, _diff, event: &DiffEvent, cx| match event {
                DiffEvent::Viewport => cx.notify(),
                DiffEvent::FirstRows { rows } => {
                    if let Some(request) = this.shown_request(cx) {
                        cx.emit(ComparisonEvent::Shown { request, rows: *rows });
                    }
                }
                DiffEvent::Complete => {
                    if let Some(request) = this.shown_request(cx) {
                        cx.emit(ComparisonEvent::Complete { request });
                    }
                }
                DiffEvent::ViewportChanged => cx.emit(ComparisonEvent::ViewportChanged),
            }),
            cx.subscribe(&workflow, |this, _workflow, event: &WorkflowEvent, cx| this.on_workflow(event, cx)),
            cx.observe(&workflow, |_, _, cx| cx.notify()),
        ];
        let mut this = ComparisonPane {
            workflow,
            diff,
            layout: Layout::Split,
            pending_shown: None,
            _subscriptions: subscriptions,
        };
        this.sync_document(false, cx);
        this
    }

    pub fn workflow(&self) -> &Entity<ComparisonWorkflow> {
        &self.workflow
    }

    fn shown_request(&self, cx: &App) -> Option<DiffRequest> {
        self.workflow.read(cx).document().map(|shown| shown.request.clone())
    }

    fn on_workflow(&mut self, event: &WorkflowEvent, cx: &mut Context<Self>) {
        match event {
            WorkflowEvent::DocumentChanged { same_file } => self.sync_document(*same_file, cx),
            WorkflowEvent::TokensChanged => {
                let workflow = self.workflow.read(cx);
                let tokens = workflow.tokens().cloned();
                let document = workflow.document().map(|shown| shown.document.clone());
                self.diff.update(cx, |diff, cx| match (document, tokens) {
                    (Some(document), Some(tokens)) => diff.set_tokens(&document, tokens, cx),
                    _ => diff.set_colours_pending(false, cx),
                });
            }
            WorkflowEvent::ColoursPending => self.diff.update(cx, |diff, cx| diff.set_colours_pending(true, cx)),
            WorkflowEvent::Reused { request } => {
                let rows = self.document_rows(cx).unwrap_or(0);
                self.pending_shown = Some((request.clone(), rows));
                cx.notify();
            }
            WorkflowEvent::Presented => {}
            WorkflowEvent::Failed { request, message } => {
                cx.emit(ComparisonEvent::Failed { request: request.clone(), message: message.clone() });
            }
        }
    }

    /// Hands the workflow's document to the drawn diff (rows), or reports the notice once it is on screen.
    fn sync_document(&mut self, same_file: bool, cx: &mut Context<Self>) {
        let workflow = self.workflow.read(cx);
        let shown = workflow.document().cloned();
        let tokens = workflow.tokens().cloned();
        let failed = workflow.state().read(cx).is_error();
        let layout = self.layout;
        match shown {
            Some(shown) if shown.has_rows() => {
                let document = shown.document.clone();
                self.diff.update(cx, |diff, cx| {
                    diff.set_document(Some(document.clone()), same_file, cx);
                    if let Some(tokens) = tokens {
                        diff.set_tokens(&document, tokens, cx);
                    }
                    diff.set_layout(layout, cx);
                });
            }
            Some(shown) => {
                self.diff.update(cx, |diff, cx| diff.set_document(None, false, cx));
                if !failed {
                    self.pending_shown = Some((shown.request, 0));
                }
            }
            None => self.diff.update(cx, |diff, cx| diff.set_document(None, false, cx)),
        }
        cx.notify();
    }

    /// For the bench (read-only): the shown document's identity (0 for none), whether a read is running, and the
    /// view's geometry.
    pub fn probe(&self, cx: &App) -> PaneProbe {
        let workflow = self.workflow.read(cx);
        PaneProbe {
            document: workflow.document().map_or(0, |shown| Arc::as_ptr(&shown.document) as usize),
            loading: workflow.is_reading(),
            replacing: workflow.is_loading(),
            rows: self.document_rows(cx),
            view: self.diff.read(cx).probe(),
        }
    }

    /// The bench's `document` event fields (C#: `BenchDriver.WriteDocument`).
    pub fn document_info(&self, cx: &App) -> Option<serde_json::Value> {
        let shown = self.workflow.read(cx).document()?;
        let (doc, request) = (&shown.document, &shown.request);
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
    pub fn is_idle(&self, cx: &App) -> bool {
        self.workflow.read(cx).is_idle()
    }

    /// The row count of the rows on screen (None while there are no rows, e.g. a notice).
    pub fn document_rows(&self, cx: &App) -> Option<usize> {
        let workflow = self.workflow.read(cx);
        if workflow.state().read(cx).is_error() {
            return None;
        }
        let shown = workflow.document()?;
        let doc = &shown.document;
        (doc.status() == Status::Complete && doc.notice().is_none() && doc.row_count(self.layout) > 0)
            .then(|| doc.row_count(self.layout))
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

    pub fn last_timings(&self, cx: &App) -> Timings {
        self.workflow.read(cx).last_timings()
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

    fn body(&self, cx: &App) -> Body {
        let state = self.workflow.read(cx).state().read(cx);
        if state.is_visible() {
            let action = match (state.action_label(), state.action()) {
                (Some(label), Some(action)) => Some((label.clone(), action.clone())),
                _ => None,
            };
            return Body::Message(state.message().clone(), action);
        }
        // The old rows stay until the new ones arrive (a re-read, or a selection that is still loading).
        if self.diff.read(cx).has_rows() { Body::Rows } else { Body::Message(SharedString::default(), None) }
    }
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
                if let Some((label, action)) = action {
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
                            .on_click(move |_: &ClickEvent, window, cx| action(window, cx)),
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
        let workflow = self.workflow.read(cx);
        let request = workflow.request().cloned();
        let (ignore_whitespace, full_context) = (workflow.ignore_whitespace(), workflow.full_context());
        let document = workflow
            .document()
            .filter(|shown| Some(&shown.request) == request.as_ref() || request.is_none())
            .map(|shown| shown.document.clone());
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
            .child(toggle("whitespace", icons::WHITESPACE, ignore_whitespace, "Ignore whitespace changes").on_click(
                cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.workflow.update(cx, |workflow, cx| workflow.set_ignore_whitespace(!ignore_whitespace, cx));
                }),
            ))
            .child(toggle("fullcontext", icons::FULL_CONTEXT, full_context, "Show the whole file").on_click(
                cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.workflow.update(cx, |workflow, cx| workflow.set_full_context(!full_context, cx));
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
