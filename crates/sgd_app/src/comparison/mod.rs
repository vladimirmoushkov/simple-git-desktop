//! The comparison pane: header (file name, folder, +/- counts), toolbar and the drawn diff (Split and Unified). Ports
//! `Desktop/Views/ComparisonPane.axaml` and `Desktop/Controls/DiffView.cs`; it draws a `ComparisonWorkflow`
//! (`sgd_workspace`), which reads, caches and colours the comparison.
//!
//! The pane binds: the workflow's events set the drawn document and its colours, and its `ViewState` gives the centered
//! message. The layout (Unified, Split, Stacked) is the view's own setting, as in C#.

#![allow(clippy::too_many_arguments)]

mod blame;
#[cfg(any(test, feature = "selfcheck"))]
mod blame_tests;
mod file_mode;
#[cfg(any(test, feature = "selfcheck"))]
mod file_tests;
mod find;
pub(crate) mod icons;
mod line_bar;
#[cfg(any(test, feature = "selfcheck"))]
mod line_tests;
mod selection;
#[cfg(any(test, feature = "selfcheck"))]
mod tests;
mod view;

use std::borrow::Cow;
use std::sync::Arc;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, Hsla, IntoElement,
    Pixels, Point, Render, SharedString, Subscription, Window, canvas, div, prelude::*, px,
};
use sgd_core::DiffRequest;
use sgd_model::Status;
use sgd_workspace::blame_state::BlameState;
use sgd_workspace::commands::history_commands;
use sgd_workspace::file_view::FileView;
use sgd_workspace::settings::{SettingsChanged, SettingsStore};
use sgd_workspace::workflow::{ComparisonEvent as WorkflowEvent, ComparisonWorkflow, LineStaging};

pub use self::blame::{BlameLinks, BlameOpening};
pub use self::file_mode::FileHead;
pub use self::view::ViewProbe;
use self::view::{DiffEvent, DiffView};
use crate::controls::a11y::{self, A11y, AccessibleExt as _, LiveSetting};
use crate::controls::menu::{MenuChoice, MenuItemSpec};
use crate::controls::{CommandMenu, MenuEntry, focus_stop, focus_stop_inside};
use crate::kit::tip;
use crate::palette::Palette;
use crate::views::command;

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

const CODE_FONT: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");
const CODE_FONT_BOLD: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf");

/// Registers JetBrains Mono, the code font (call once at start, before the first window is drawn).
pub fn init(cx: &mut App) {
    if let Err(error) = cx.text_system().add_fonts(vec![Cow::Borrowed(CODE_FONT), Cow::Borrowed(CODE_FONT_BOLD)]) {
        log::error!("could not register the code font: {error}");
    }
}

/// The layout choice every pane of the window shares and the settings remember (C#: `ComparisonPane.Panes` and
/// `OnLayoutPicked`, which saves `ComparisonLayout`). The window calls `share_layout` once; panes made after that follow
/// it. Without it (a pane drawn alone, the diff example) a pane keeps its own layout.
pub struct LayoutChoice {
    layout: Layout,
    settings: Entity<SettingsStore>,
    _settings_changed: Subscription,
}

/// The shared layout changed (the user picked one, or the settings changed elsewhere).
pub struct LayoutChanged(pub Layout);

impl EventEmitter<LayoutChanged> for LayoutChoice {}

struct SharedLayout(Entity<LayoutChoice>);

impl Global for SharedLayout {}

fn parse_layout(text: Option<&str>) -> Layout {
    match text.map(str::to_ascii_lowercase).as_deref() {
        Some("unified") => Layout::Unified,
        Some("stacked") => Layout::Stacked,
        _ => Layout::Split,
    }
}

fn layout_name(layout: Layout) -> &'static str {
    match layout {
        Layout::Unified => "Unified",
        Layout::Split => "Split",
        Layout::Stacked => "Stacked",
    }
}

impl LayoutChoice {
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// The user picked a layout: all panes follow, and the settings keep it.
    pub fn pick(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if layout == self.layout {
            return;
        }
        self.layout = layout;
        cx.emit(LayoutChanged(layout));
        self.settings.update(cx, |settings, cx| {
            settings.update_in(cx, |settings| settings.comparison_layout = Some(layout_name(layout).to_string()))
        });
        cx.notify();
    }
}

/// Makes the layout choice of the window's panes follow `settings` and be saved in them. Call it before the panes are
/// made.
pub fn share_layout(settings: Entity<SettingsStore>, cx: &mut App) {
    let choice = cx.new(|cx| {
        let layout = parse_layout(settings.read(cx).current().comparison_layout.as_deref());
        // The settings may still be loading at start-up: follow them when they arrive (or change elsewhere).
        let changed = cx.subscribe(&settings, |this: &mut LayoutChoice, settings, _: &SettingsChanged, cx| {
            let layout = parse_layout(settings.read(cx).current().comparison_layout.as_deref());
            if layout != this.layout {
                this.layout = layout;
                cx.emit(LayoutChanged(layout));
                cx.notify();
            }
        });
        LayoutChoice { layout, settings: settings.clone(), _settings_changed: changed }
    });
    cx.set_global(SharedLayout(choice));
}

const MORE_MENU: &[MenuEntry] = &[
    MenuEntry::Command(history_commands::FILE_HISTORY),
    MenuEntry::Command(history_commands::BLAME),
    MenuEntry::Separator,
    MenuEntry::Command(history_commands::REVEAL_FILE),
    MenuEntry::Command(history_commands::OPEN_TERMINAL_HERE),
    MenuEntry::Command(history_commands::COPY_PATH),
    MenuEntry::Command(history_commands::COPY_RELATIVE_PATH),
    MenuEntry::Command(history_commands::OPEN_IN_EDITOR),
    MenuEntry::Command(history_commands::OPEN_FILE_EXTERNALLY),
    MenuEntry::Separator,
    MenuEntry::Command(history_commands::EXPORT_PATCH),
];

/// What the body shows.
enum Body {
    Rows,
    Message(SharedString, Option<(SharedString, sgd_workspace::Handler)>),
}

pub struct ComparisonPane {
    workflow: Entity<ComparisonWorkflow>,
    diff: Entity<DiffView>,
    layout: Layout,
    /// The window's shared layout choice, when it has one (`share_layout`).
    shared: Option<Entity<LayoutChoice>>,
    /// The "More" menu and where its button was drawn last frame.
    menu: Entity<CommandMenu>,
    /// The diff's own context menu (Copy, Select all), opened by a right-click on the text.
    context_menu: Entity<CommandMenu>,
    more_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The toolbar's buttons, each a tab stop, as they stand: the three layouts, the two toggles, previous and next
    /// change, Find and More (C#: a stop for each).
    toolbar_stops: [FocusHandle; 9],
    /// A notice, an error or a reused comparison that must report `Shown` once it is on screen.
    pending_shown: Option<(DiffRequest, usize)>,
    /// Line staging (the Changes pane only): the bar in the header and the line commands in the menu.
    lines: Option<Entity<LineStaging>>,
    find: Option<find::FindBar>,
    find_generation: u64,
    /// A whole file shown in place of the comparison (see `file_mode`), with its reader and its drawn text.
    file: Entity<FileView>,
    file_diff: Entity<DiffView>,
    file_mode: Option<file_mode::FileMode>,
    /// Who changed each line of that file, when the file view is a blame.
    blame: Entity<BlameState>,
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
        self.active_diff().read(cx).focus_handle(cx)
    }
}

impl ComparisonPane {
    pub fn new(workflow: Entity<ComparisonWorkflow>, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(DiffView::new);
        let menu = cx.new(|cx| CommandMenu::new("More comparison actions", cx));
        let context_menu = cx.new(|cx| CommandMenu::new("Comparison", cx));
        let shared = cx.try_global::<SharedLayout>().map(|shared| shared.0.clone());
        let layout = shared.as_ref().map_or(Layout::Split, |shared| shared.read(cx).layout());
        let mut subscriptions = vec![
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
                DiffEvent::Marked => {}
            }),
            cx.subscribe(&workflow, |this, _workflow, event: &WorkflowEvent, cx| this.on_workflow(event, cx)),
            cx.observe(&workflow, |this, _, cx| {
                this.follow_selection(cx);
                cx.notify();
            }),
        ];
        if let Some(shared) = &shared {
            subscriptions.push(cx.subscribe(shared, |this, _, event: &LayoutChanged, cx| this.set_layout(event.0, cx)));
        }
        let (file, file_diff) = Self::new_file_parts(cx);
        let blame = Self::new_blame_state(cx);
        let mut this = ComparisonPane {
            workflow,
            diff,
            layout,
            shared,
            menu,
            context_menu,
            more_bounds: Rc::default(),
            toolbar_stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            pending_shown: None,
            lines: None,
            find: None,
            find_generation: 0,
            file,
            file_diff,
            file_mode: None,
            blame,
            _subscriptions: subscriptions,
        };
        let pane = cx.weak_entity();
        this.diff.update(cx, |diff, _| {
            diff.set_context_menu_handler(Box::new(move |position, side, has_selection, window, cx| {
                pane.update(cx, |pane, cx| pane.open_context_menu(position, side, has_selection, window, cx)).ok();
            }));
        });
        this.sync_document(false, cx);
        this
    }

    /// The diff moves its keyboard line with Up and Down (line staging), so the window leaves the keys to it.
    pub fn keeps_arrows(&self, cx: &App) -> bool {
        self.active_diff().read(cx).keeps_arrows()
    }

    /// Lines of this pane's comparison can be picked for staging (the Changes pane; see `line_bar` and `view.rs`).
    pub fn set_line_staging(&mut self, lines: Entity<LineStaging>, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.observe(&lines, |_, _, cx| cx.notify()));
        self.diff.update(cx, |diff, cx| diff.set_line_staging(lines.clone(), cx));
        self.lines = Some(lines);
    }

    /// The diff's context menu (C#: the `ContextFlyout` of the `DiffView`): Copy, which needs a selection, and
    /// Select all. Neither is a command (Primary+C and Primary+A belong to the focused text), so the items carry their
    /// own actions.
    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        side: Option<usize>,
        has_selection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let primary = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
        let diff = self.active_diff().clone();
        let copy = {
            let diff = diff.clone();
            MenuChoice::Item(MenuItemSpec {
                id: "diff:copy".into(),
                label: "Copy".into(),
                gesture: Some(format!("{primary}C").into()),
                detail: None,
                tooltip: if has_selection {
                    format!("Copy the selected text ({primary}C)").into()
                } else {
                    "Select some text first".into()
                },
                enabled: has_selection,
                checked: None,
                run: Rc::new(move |_, cx| diff.update(cx, |diff, cx| diff.copy_selection(cx))),
            })
        };
        let select_all = MenuChoice::Item(MenuItemSpec {
            id: "diff:select-all".into(),
            label: "Select all".into(),
            gesture: Some(format!("{primary}A").into()),
            detail: None,
            tooltip: format!("Select all the text of this side ({primary}A)").into(),
            enabled: true,
            checked: None,
            run: Rc::new(move |_, cx| diff.update(cx, |diff, cx| diff.select_all(side, cx))),
        });
        let mut entries = self.blame_entries(cx);
        entries.extend([copy, select_all]);
        if self.file_mode.is_none() {
            entries.extend(line_bar::menu_entries(self.lines.as_ref(), cx));
        }
        self.context_menu.update(cx, |menu, cx| menu.open_custom(position, Anchor::TopLeft, &entries, window, cx));
    }

    /// The menu key and Shift+F10 with the diff focused (C#: Avalonia opens the focused control's `ContextFlyout`): the
    /// menu opens near the top-left of the diff. False when the diff is not drawn yet.
    pub fn open_context_menu_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let diff = self.active_diff().clone();
        diff.update(cx, |diff, cx| diff.target_keyboard_line(cx));
        let diff = diff.read(cx);
        let Some(bounds) = diff.probe().bounds else { return false };
        let has_selection = diff.has_selection();
        let at = Point { x: bounds.left() + px(48.), y: bounds.top() + px(48.) };
        self.open_context_menu(at, None, has_selection, window, cx);
        true
    }

    pub fn workflow(&self) -> &Entity<ComparisonWorkflow> {
        &self.workflow
    }

    fn shown_request(&self, cx: &App) -> Option<DiffRequest> {
        self.workflow.read(cx).document().map(|shown| shown.request.clone())
    }

    fn on_workflow(&mut self, event: &WorkflowEvent, cx: &mut Context<Self>) {
        match event {
            WorkflowEvent::DocumentChanged { same_file } => {
                self.sync_document(*same_file, cx);
                self.follow_comparison(cx);
            }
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
            WorkflowEvent::Presented => self.follow_comparison(cx),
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
        self.search_again(cx);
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
            && !self.lines.as_ref().is_some_and(|lines| lines.read(cx).reading_staged_lines())
            && !self.finding()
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
        if self.layout != layout {
            self.layout = layout;
            self.diff.update(cx, |diff, cx| diff.set_layout(layout, cx));
            self.search_again(cx);
            cx.notify();
        }
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// The user picked a layout in the toolbar: every pane follows and the settings keep it.
    fn pick_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        match self.shared.clone() {
            Some(shared) => shared.update(cx, |choice, cx| choice.pick(layout, cx)),
            None => self.set_layout(layout, cx),
        }
    }

    /// The "More" menu: this file's actions, then the patch (C#: the `MoreButton`'s flyout).
    fn open_more_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.more_bounds.get();
        self.menu.update(cx, |menu, cx| menu.open_below(bounds, true, MORE_MENU, window, cx));
    }

    pub fn last_timings(&self, cx: &App) -> Timings {
        self.workflow.read(cx).last_timings()
    }

    /// Moves keyboard focus to the diff (F6 pane focus).
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.active_diff().read(cx).focus_handle(cx), cx);
    }

    fn toggle_whitespace(&mut self, cx: &mut Context<Self>) {
        self.workflow.update(cx, |workflow, cx| workflow.set_ignore_whitespace(!workflow.ignore_whitespace(), cx));
    }

    fn toggle_full_context(&mut self, cx: &mut Context<Self>) {
        self.workflow.update(cx, |workflow, cx| workflow.set_full_context(!workflow.full_context(), cx));
    }

    pub fn next_change(&mut self, cx: &mut Context<Self>) {
        if self.file_mode.is_some() {
            return;
        }
        self.diff.update(cx, |diff, cx| diff.next_change(cx));
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        if self.file_mode.is_some() {
            return;
        }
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
        if self.file_mode.is_some() {
            return self.render_file(window, cx);
        }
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
        let find = self.find_bar(window, cx);
        let header = self.render_header(&palette, window, cx);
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
                    .w_full()
                    .px(px(16.0))
                    // A long sentence (a file that is too large to show) wraps inside the pane.
                    .child(
                        div()
                            .max_w_full()
                            .relative()
                            .text_center()
                            .text_size(px(13.0))
                            .text_color(palette.text_muted)
                            .child(crate::kit::probe("comparison:message"))
                            .child(text),
                    );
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
            .children(find)
            .child(content)
            .child(self.menu.clone())
            .child(self.context_menu.clone())
            .into_any_element()
    }
}

impl ComparisonPane {
    /// The header (`ComparisonPane.axaml`, 40 px): the file name, its folder, the counts and the state tag at the left;
    /// the layout segments, the two toggles, the change navigation with its position and the More menu at the right.
    fn render_header(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = *palette;
        let workflow = self.workflow.read(cx);
        let request = workflow.request().cloned();
        let (ignore_whitespace, full_context) = (workflow.ignore_whitespace(), workflow.full_context());
        let document = workflow
            .document()
            .filter(|shown| Some(&shown.request) == request.as_ref() || request.is_none())
            .map(|shown| shown.document.clone());
        let counted = document.as_ref().filter(|doc| doc.status() != Status::TooLarge);
        // While lines are picked in a narrow comparison the bar needs the room: the folder and the counts step aside
        // (the list row and the name's tooltip still have the folder).
        let narrow = line_bar::is_narrow(self.lines.as_ref(), &self.diff, cx);
        // A conflicted file names its unmerged state ("Conflict · both modified") whatever the comparison shows.
        let state =
            workflow.conflict().map(|conflict| conflict.label()).or_else(|| counted.and_then(|doc| doc.state_label()));

        // It takes what the toolbar leaves, less 8 px: the name and the folder trim (C#: `ShrinkPanel`), the counts and
        // the tag keep their width, and nothing touches the layout segments.
        let mut left =
            div().id("comparison-title").flex().flex_1().items_center().min_w_0().mr(px(8.0)).overflow_hidden();
        if let Some(request) = &request {
            let (name, directory) = split_path(&request.path);
            let renamed = request.old_path.as_ref().filter(|old| *old != &request.path);
            // Renames read "old → new"; the old directory shows only when it differs.
            let title: String = match renamed {
                Some(old) => {
                    let (old_name, old_directory) = split_path(old);
                    if old_directory == directory {
                        format!("{old_name} → {name}")
                    } else {
                        format!("{old} → {name}")
                    }
                }
                None => name.to_string(),
            };
            let full = match renamed {
                Some(old) => format!("{old} → {}", request.path),
                None => request.path.clone(),
            };
            left = left
                .child(
                    div()
                        .id("file-name")
                        .min_w(px(40.0))
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_size(px(13.0))
                        .tooltip(tip(full))
                        .relative()
                        .child(crate::kit::probe("header:name"))
                        .child(a11y::text("file-name-text", title)),
                )
                .when(!narrow, |left| {
                    left.child(
                        div()
                            .min_w(px(40.0))
                            .truncate()
                            .ml(px(8.0))
                            .text_size(px(13.0))
                            .text_color(palette.text_muted)
                            .relative()
                            .child(crate::kit::probe("header:folder"))
                            .child(a11y::text("file-directory", directory.to_string())),
                    )
                });
            // "+10 −2" with a true minus sign; a side with nothing is omitted.
            if let Some(doc) = counted.filter(|_| !narrow) {
                if doc.additions > 0 {
                    left = left.child(
                        div()
                            .flex_none()
                            .ml(px(14.0))
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(palette.diff_added_mark)
                            .relative()
                            .child(crate::kit::probe("header:additions"))
                            .child(a11y::text("additions", format!("+{}", group(doc.additions)))),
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
                            .child(a11y::text("removals", format!("−{}", group(doc.removals)))),
                    );
                }
            }
            if let Some(state) = state {
                left = left.child(
                    div()
                        .flex_none()
                        .max_w(px(260.0))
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
                        .relative()
                        .child(crate::kit::probe("header:tag"))
                        .child(div().truncate().child(a11y::text("state-tag", state))),
                );
            }
        }

        // (while a message stands in its place, a comparison has no changes to go to: "Reading changes…")
        let (current, total, can_previous, can_next) = if matches!(self.body(cx), Body::Message(..)) {
            (0, 0, false, false)
        } else {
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

        let segment =
            |id: &'static str, icon: &'static str, layout: Layout, tip_text: &'static str, name: &'static str| {
                let checked = self.layout == layout;
                div()
                    .id(id)
                    .a11y(A11y::radio(name, checked))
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
                    .relative()
                    .child(crate::kit::probe(format!("layout:{id}")))
                    .tooltip(tip(tip_text))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.pick_layout(layout, cx);
                    }))
            };
        let pane = cx.entity();
        // A toolbar button as a tab stop: the key does what the click does.
        type Act = fn(&mut ComparisonPane, &mut Window, &mut Context<ComparisonPane>);
        let stop = |index: usize, button: gpui::Stateful<gpui::Div>, enabled: bool, act: Act, cx: &App| {
            let pane = pane.clone();
            let press = move |window: &mut Window, cx: &mut App| pane.update(cx, |this, cx| act(this, window, cx));
            // The three layout segments touch: their ring stays inside, or the next one covers half of it.
            let ringed = if index < 3 { focus_stop_inside } else { focus_stop };
            ringed(button, &self.toolbar_stops[index], enabled, press, window, cx)
        };
        let toggle =
            |id: &'static str, icon: &'static str, checked: bool, tip_text: &'static str, name: &'static str| {
                div()
                    .id(id)
                    .a11y(A11y::button(name).toggled(checked))
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .when(checked, |d| d.bg(palette.accent_soft))
                    .when(!checked, |d| d.hover(|s| s.bg(palette.row_hover)))
                    .child(icons::icon(icon, if checked { palette.accent } else { palette.text_muted }, 15.0))
                    .relative()
                    .child(crate::kit::probe(format!("toolbar:{id}")))
                    .tooltip(tip(tip_text))
            };
        // The change buttons are the commands' (tooltip with the gesture, name, help text); the pane decides whether
        // there is a change to go to.
        let step = |id: &'static str, icon: &'static str, command_id: &'static str, enabled: bool| {
            let view = command::command(command_id, cx);
            let color: Hsla = if enabled { palette.text_muted } else { palette.text_disabled };
            div()
                .id(id)
                .a11y(view.a11y().disabled(!enabled))
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(palette.row_hover)))
                .child(icons::icon(icon, color, 15.0))
                .relative()
                .child(crate::kit::probe(format!("toolbar:{id}")))
                .tooltip(tip(if enabled { view.tooltip.clone() } else { view.description.clone() }))
        };

        let find = command::command(history_commands::FIND, cx);
        let searchable = self.diff.read(cx).has_rows();
        let more_bounds = self.more_bounds.clone();
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .id("layout-segments")
                    .a11y(A11y::group("Layout"))
                    .flex()
                    .items_center()
                    .mr(px(6.0))
                    .p(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.panel_alt_bg)
                    .child(stop(
                        0,
                        segment(
                            "unified",
                            icons::UNIFIED,
                            Layout::Unified,
                            "Unified: one column, removed lines above added lines",
                            "Unified layout",
                        ),
                        true,
                        |this, _, cx| this.pick_layout(Layout::Unified, cx),
                        cx,
                    ))
                    .child(stop(
                        1,
                        segment(
                            "split",
                            icons::SPLIT,
                            Layout::Split,
                            "Side by side: before on the left, after on the right",
                            "Side by side layout",
                        ),
                        true,
                        |this, _, cx| this.pick_layout(Layout::Split, cx),
                        cx,
                    ))
                    .child(stop(
                        2,
                        segment(
                            "stacked",
                            icons::STACKED,
                            Layout::Stacked,
                            "Stacked: before above, after below",
                            "Stacked layout",
                        ),
                        true,
                        |this, _, cx| this.pick_layout(Layout::Stacked, cx),
                        cx,
                    )),
            )
            .child(stop(
                3,
                toggle(
                    "whitespace",
                    icons::WHITESPACE,
                    ignore_whitespace,
                    "Ignore whitespace changes",
                    "Ignore whitespace changes",
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.toggle_whitespace(cx))),
                true,
                |this, _, cx| this.toggle_whitespace(cx),
                cx,
            ))
            .child(stop(
                4,
                toggle("fullcontext", icons::FULL_CONTEXT, full_context, "Show the whole file", "Show the whole file")
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.toggle_full_context(cx))),
                true,
                |this, _, cx| this.toggle_full_context(cx),
                cx,
            ))
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(6.0)).bg(palette.line))
            .child(stop(
                5,
                step("previous", icons::ARROW_UP, history_commands::PREVIOUS_CHANGE, can_previous)
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.previous_change(cx))),
                can_previous,
                |this, _, cx| this.previous_change(cx),
                cx,
            ))
            .child(
                div()
                    .id("change-position")
                    .a11y(A11y::status(position.clone(), LiveSetting::Polite))
                    .min_w(px(36.0))
                    .mx(px(2.0))
                    .flex()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(palette.text_muted)
                    .child(SharedString::from(position)),
            )
            .child(stop(
                6,
                step("next", icons::ARROW_DOWN, history_commands::NEXT_CHANGE, can_next)
                    .relative()
                    .child(crate::kit::probe("diff:next"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| this.next_change(cx))),
                can_next,
                |this, _, cx| this.next_change(cx),
                cx,
            ))
            .child(stop(
                7,
                div()
                    .id("find-in-comparison")
                    .a11y(find.a11y().disabled(!searchable).expanded(self.find.is_some()))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .when(self.find.is_some(), |d| d.bg(palette.accent_soft))
                    .when(searchable, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(palette.row_hover))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_find(window, cx)))
                    })
                    .child(crate::kit::icon(
                        crate::kit::ic::SEARCH,
                        16.,
                        if searchable { palette.text_muted } else { palette.text_disabled },
                    ))
                    .relative()
                    .child(crate::kit::probe("toolbar:find"))
                    .tooltip(tip(find.tooltip)),
                searchable,
                |this, window, cx| this.open_find(window, cx),
                cx,
            ))
            .child(stop(
                8,
                div()
                    .id("more")
                    .a11y(A11y::button("More comparison actions").expanded(self.menu.read(cx).is_open()))
                    .relative()
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.row_hover))
                    .child(icons::icon(icons::MORE, palette.text_muted, 15.0))
                    .child(canvas(move |bounds, _, _| more_bounds.set(bounds), |_, _, _, _| {}).absolute().size_full())
                    .child(crate::kit::probe("toolbar:more"))
                    .when(!self.menu.read(cx).is_open(), |d| d.tooltip(tip("More actions for this file")))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_more_menu(window, cx))),
                true,
                |this, window, cx| this.open_more_menu(window, cx),
                cx,
            ));

        div()
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl(px(14.0))
            .pr(px(6.0))
            .child(left)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .children(self.lines.as_ref().and_then(|lines| line_bar::bar(lines, narrow, &palette, cx)))
                    .child(toolbar),
            )
    }
}
