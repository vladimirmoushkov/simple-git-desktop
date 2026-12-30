//! Blame in a pane: the column beside the file's lines (who last changed them), its keys and menu, and the header's
//! part of it. The reading is `sgd_workspace::blame_state`; the lines are the file view's drawn diff.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, ScrollEvent, SharedString, Window, canvas, div,
    prelude::*, px,
};
use sgd_core::{BlameCommit, BlameGroup, DiffKind};
use sgd_model::Document;
use sgd_workspace::blame_state::{BlameSource, BlameState, BlameStateEvent, BlameTarget, label_now, refusal};
use sgd_workspace::file_view::FileRequest;
use sgd_workspace::operations::OperationTracker;

use super::file_mode::FileHead;
use super::{ComparisonPane, icons};
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::focus_stop;
use crate::controls::menu::{MenuChoice, MenuItemSpec};
use crate::kit::tip;
use crate::palette::Palette;

const LINE_HEIGHT: f32 = 20.0;
/// The column with all three of its parts, without the time, and with the author alone.
const WIDE: f32 = 264.0;
const MEDIUM: f32 = 184.0;
const NARROW: f32 = 124.0;
/// Pane widths below which the column drops the time, then the commit's ID.
const DROP_TIME_BELOW: f32 = 720.0;
const DROP_ID_BELOW: f32 = 540.0;

/// Selects a commit in History, and a file (by its path) in that commit.
pub type ShowCommit = Rc<dyn Fn(String, String, &mut Window, &mut App)>;

/// Lists the history of the file that the comparison is of, with a commit selected in it.
pub type ShowFileHistory = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// Why there is no history to list for the file that the comparison is of. `None`: there is one.
pub type NoFileHistory = Rc<dyn Fn(&App) -> Option<&'static str>>;

/// What the window does for a blame: each of these shows History's list. The window closes a file view that History
/// has then; one of Changes stays as it is, for the way back.
#[derive(Clone)]
pub struct BlameLinks {
    pub show_commit: ShowCommit,
    pub show_file_history: ShowFileHistory,
    pub no_file_history: NoFileHistory,
}

/// What the window gives a pane to show a blame.
pub struct BlameOpening {
    /// The name of the button that returns to the comparison.
    pub back: &'static str,
    pub operations: Entity<OperationTracker>,
    pub links: BlameLinks,
}

/// Present in a file view that is a blame.
pub(super) struct BlameUi {
    links: BlameLinks,
    /// The line at the top of the comparison: the file is opened there.
    pub(super) top: Option<u32>,
    /// What the comparison beneath was made of when the working file was read.
    over: Over,
    /// The toggle for white space, a tab stop.
    white_space_stop: FocusHandle,
    /// The pane's width as it was last painted.
    width: Rc<Cell<f32>>,
}

/// The comparison's lines and the checked-out commit.
#[derive(Default)]
struct Over {
    document: Option<Arc<Document>>,
    head: Option<String>,
}

/// What the right-click menu and Enter do with the group of a line.
#[derive(Clone)]
struct GroupFacts {
    line: u32,
    commit: BlameCommit,
    group: BlameGroup,
}

fn lines_said(first: u32, count: u32) -> String {
    match count {
        1 => format!("Line {first}"),
        _ => format!("Lines {first} to {}", first + count - 1),
    }
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

impl ComparisonPane {
    pub(super) fn new_blame_state(cx: &mut Context<Self>) -> Entity<BlameState> {
        let blame = cx.new(|_| BlameState::default());
        cx.subscribe(&blame, |this, _, event: &BlameStateEvent, cx| this.on_blame(event.clone(), cx)).detach();
        cx.observe(&blame, |_, _, cx| cx.notify()).detach();
        blame
    }

    pub fn blame_state(&self) -> &Entity<BlameState> {
        &self.blame
    }

    pub fn shows_blame(&self) -> bool {
        self.file_mode.as_ref().is_some_and(|mode| mode.blame.is_some())
    }

    /// Why the file of the shown comparison has no blame; None when it has one.
    pub fn blame_refusal(&self, cx: &App) -> Option<&'static str> {
        let workflow = self.workflow.read(cx);
        refusal(workflow.request(), workflow.current_document().map(Arc::as_ref))
    }

    /// Blame of the file whose comparison is shown: the working file, or the file as the compared commit has it.
    pub fn show_blame(&mut self, opening: BlameOpening, window: &mut Window, cx: &mut Context<Self>) {
        if self.blame_refusal(cx).is_some() {
            return;
        }
        let workflow = self.workflow.read(cx);
        let Some(request) = workflow.request() else { return };
        let Some((git, location, head)) = workflow.source() else { return };
        let commit = (request.kind == DiffKind::Commit).then(|| request.commit.clone()).flatten();
        let target = BlameTarget { path: request.path.clone(), commit, line: None };
        let over = Over { document: workflow.current_document().cloned(), head: head.clone() };
        let top = over.document.as_ref().and_then(|_| self.diff.read(cx).top_new_line());
        let source = BlameSource { git, location, head, operations: opening.operations };
        let head = FileHead { back: opening.back, as_of: SharedString::default(), keyboard: None };
        self.show_blame_of(source, target, head, opening.links, window, cx);
        if let Some(ui) = self.file_mode.as_mut().and_then(|mode| mode.blame.as_mut()) {
            (ui.top, ui.over) = (top, over);
        }
    }

    /// Blame of a file that need not be the comparison's, at a line of it. (`head` needs no "as of": a blame says it.)
    pub fn show_blame_of(
        &mut self,
        source: BlameSource,
        target: BlameTarget,
        head: FileHead,
        links: BlameLinks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_mode(head, window, cx);
        if let Some(mode) = &mut self.file_mode {
            mode.blame = Some(BlameUi {
                links,
                top: None,
                over: Over { document: self.workflow.read(cx).current_document().cloned(), head: source.head.clone() },
                white_space_stop: cx.focus_handle().tab_stop(true),
                width: Rc::new(Cell::new(f32::MAX)),
            });
        }
        self.file_diff.update(cx, |diff, _| diff.set_line_keys(true));
        self.blame.update(cx, |blame, cx| blame.open(source, target, cx));
    }

    /// The comparison beneath was read: where the working file or the checked-out commit is another now, the blame of
    /// the working file is read again.
    pub(super) fn follow_comparison(&mut self, cx: &mut Context<Self>) {
        let workflow = self.workflow.read(cx);
        let document = workflow.current_document().cloned();
        let head = workflow.source().and_then(|(_, _, head)| head);
        let Some(over) = self.file_mode.as_mut().and_then(|mode| mode.blame.as_mut()).map(|ui| &mut ui.over) else {
            return;
        };
        let moved = head != over.head;
        let edited = matches!((&document, &over.document), (Some(now), Some(before)) if !Arc::ptr_eq(now, before));
        over.head = head.clone();
        over.document = document.or(over.document.take());
        if moved || edited {
            self.blame.update(cx, |blame, cx| blame.refresh(head, cx));
        }
    }

    /// The file the blame is reading, as the file view names it.
    fn blamed(&self, line: Option<u32>, cx: &App) -> Option<FileRequest> {
        let target = self.blame.read(cx).target()?;
        Some(FileRequest { path: target.path.clone(), commit: target.commit.clone(), line: line.or(target.line) })
    }

    fn on_blame(&mut self, event: BlameStateEvent, cx: &mut Context<Self>) {
        if !self.shows_blame() {
            return;
        }
        let Some(request) = self.blamed(None, cx) else { return };
        match event {
            BlameStateEvent::Retargeted => self.file.update(cx, |file, cx| file.expect(request, cx)),
            BlameStateEvent::Text(text) => {
                self.file.update(cx, |file, cx| file.show_bytes(request, text.as_ref().clone(), cx))
            }
            BlameStateEvent::Failed(message) => self.file.update(cx, |file, cx| file.show_message(message, cx)),
        }
    }

    /// Back: to the file as it was shown before "Blame before this change", else to the comparison.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_blame() && self.blame.update(cx, |blame, cx| blame.back(cx)) {
            window.focus(&self.file_diff.read(cx).focus_handle(cx), cx);
            return;
        }
        self.close_file(window, cx);
    }

    fn facts_at(&self, line: u32, cx: &App) -> Option<GroupFacts> {
        let (group, commit) = self.blame.read(cx).group_at(line)?;
        Some(GroupFacts { line, commit: commit.clone(), group: group.clone() })
    }

    fn marked_facts(&self, cx: &App) -> Option<GroupFacts> {
        self.facts_at(self.file_diff.read(cx).marked_line()?, cx)
    }

    fn links(&self) -> Option<&BlameLinks> {
        self.file_mode.as_ref()?.blame.as_ref().map(|ui| &ui.links)
    }

    /// Selects the commit in History, and the file in it.
    fn show_in_history(&mut self, id: String, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(show) = self.links().map(|links| links.show_commit.clone()) else { return };
        window.defer(cx, move |window, cx| show(id, path, window, cx));
    }

    /// Lists the file's own history, with the commit selected there.
    fn show_file_history(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(show) = self.links().map(|links| links.show_file_history.clone()) else { return };
        window.defer(cx, move |window, cx| show(id, window, cx));
    }

    /// The actions of the marked line's group, for the menus.
    pub(super) fn blame_entries(&self, cx: &mut Context<Self>) -> Vec<MenuChoice> {
        if !self.shows_blame() {
            return Vec::new();
        }
        let Some(facts) = self.marked_facts(cx) else { return Vec::new() };
        let pane = cx.weak_entity();
        let item = |id: &'static str, label: &'static str, tooltip: &'static str, enabled: bool, run| {
            MenuChoice::Item(MenuItemSpec {
                id: id.into(),
                label: label.into(),
                gesture: None,
                detail: None,
                tooltip: tooltip.into(),
                enabled,
                checked: None,
                run,
            })
        };
        let committed = !facts.commit.uncommitted;
        let show = {
            let (pane, id, path) = (pane.clone(), facts.commit.id.clone(), facts.group.path.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                pane.update(cx, |pane, cx| pane.show_in_history(id.clone(), path.clone(), window, cx)).ok();
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        let no_file_history = self.links().and_then(|links| (links.no_file_history)(cx));
        let file_history = {
            let (pane, id) = (pane.clone(), committed.then(|| facts.commit.id.clone()));
            Rc::new(move |window: &mut Window, cx: &mut App| {
                pane.update(cx, |pane, cx| pane.show_file_history(id.clone(), window, cx)).ok();
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        let before = {
            let (pane, line) = (pane.clone(), facts.line);
            Rc::new(move |_: &mut Window, cx: &mut App| {
                pane.update(cx, |pane, cx| pane.blame.update(cx, |blame, cx| blame.before(line, cx))).ok();
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        let copy = {
            let id = facts.commit.id.clone();
            Rc::new(move |_: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        vec![
            item(
                "blame:show-in-history",
                "Show in History",
                if committed { "Select this commit in History" } else { "This line is not committed yet" },
                committed,
                show,
            ),
            item(
                "blame:file-history",
                "History of this file",
                no_file_history.unwrap_or("List the commits that changed this file, also under its earlier names"),
                no_file_history.is_none(),
                file_history,
            ),
            item(
                "blame:before",
                "Blame before this change",
                if facts.group.previous.is_some() {
                    "Who had changed the lines before this commit did"
                } else {
                    "The file began with this commit"
                },
                facts.group.previous.is_some(),
                before,
            ),
            item(
                "blame:copy-id",
                "Copy commit ID",
                if committed { "Copy the full ID of this commit" } else { "This line is not committed yet" },
                committed,
                copy,
            ),
            MenuChoice::Separator,
        ]
    }

    /// Lines with Up and Down, groups with Alt as well, Enter for the commit; false when the key is not one of them.
    pub(super) fn blame_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.shows_blame() || !self.file_diff.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let alt = modifiers.alt && !modifiers.shift && !modifiers.control && !modifiers.platform;
        if alt && matches!(key, "up" | "down") {
            let diff = self.file_diff.read(cx);
            let from = diff.marked_line().unwrap_or_else(|| diff.top_line());
            if let Some(line) = self.blame.read(cx).next_group(from, key == "down") {
                self.file_diff.update(cx, |diff, cx| diff.move_mark_to(line, cx));
            }
            return true;
        }
        if modifiers.modified() {
            return false;
        }
        match key {
            "up" => self.file_diff.update(cx, |diff, cx| diff.move_mark(-1, cx)),
            "down" => self.file_diff.update(cx, |diff, cx| diff.move_mark(1, cx)),
            "pageup" => self.file_diff.update(cx, |diff, cx| diff.move_mark_by_page(false, cx)),
            "pagedown" => self.file_diff.update(cx, |diff, cx| diff.move_mark_by_page(true, cx)),
            "enter" => {
                if let Some(facts) = self.marked_facts(cx).filter(|facts| !facts.commit.uncommitted) {
                    self.show_in_history(facts.commit.id, facts.group.path, window, cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The header of a blame: as of when, and the toggle for white space.
    pub(super) fn blame_as_of(&self, cx: &App) -> SharedString {
        let blame = self.blame.read(cx);
        match (blame.target().and_then(|target| target.commit.as_deref()), blame.of()) {
            (None, _) => "with what is not committed".into(),
            (Some(_), Some(of)) => format!("as of {} · {}", short(&of.id), of.summary).into(),
            (Some(id), None) => format!("as of {}", short(id)).into(),
        }
    }

    pub(super) fn blame_toggle(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ui = self.file_mode.as_ref()?.blame.as_ref()?;
        let checked = self.blame.read(cx).ignore_whitespace();
        let palette = *palette;
        let pane = cx.weak_entity();
        let toggle = move |window: &mut Window, cx: &mut App| {
            let line = pane.update(cx, |pane, cx| pane.file_diff.read(cx).marked_line()).ok().flatten();
            pane.update(cx, |pane, cx| {
                pane.blame.update(cx, |blame, cx| blame.set_ignore_whitespace(!checked, line, cx));
                window.focus(&pane.file_diff.read(cx).focus_handle(cx), cx);
            })
            .ok();
        };
        let press = toggle.clone();
        let button = div()
            .id("blame-whitespace")
            .a11y(A11y::button("Ignore white space").toggled(checked))
            .flex_none()
            .size(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .when(checked, |d| d.bg(palette.accent_soft))
            .when(!checked, |d| d.hover(move |s| s.bg(palette.row_hover)))
            .child(icons::icon(icons::WHITESPACE, if checked { palette.accent } else { palette.text_muted }, 15.0))
            .relative()
            .child(crate::kit::probe("blame:whitespace"))
            .tooltip(tip("Ignore white space: changes of spaces and tabs alone do not count"))
            .on_click(move |_: &ClickEvent, window, cx| toggle(window, cx));
        Some(focus_stop(button, &ui.white_space_stop, true, press, window, cx).into_any_element())
    }

    /// What is not shown, and why: one standing line above the text.
    pub(super) fn blame_notice(&self, palette: &Palette, cx: &App) -> Option<AnyElement> {
        if !self.shows_blame() {
            return None;
        }
        let notice = self.blame.read(cx).notice()?.clone();
        Some(
            div()
                .id("blame-notice")
                .a11y(A11y::status(notice.clone(), LiveSetting::Polite))
                .flex_none()
                .px(px(12.0))
                .py(px(4.0))
                .bg(palette.accent_soft)
                .text_size(px(12.0))
                .text_color(palette.text)
                .relative()
                .child(crate::kit::probe("blame:notice"))
                .child(notice)
                .into_any_element(),
        )
    }

    /// The column: for every group of lines on screen, its commit at the first of them.
    pub(super) fn blame_column(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ui = self.file_mode.as_ref()?.blame.as_ref()?;
        let measured = ui.width.clone();
        let pane_width = measured.get();
        let (width, with_time, with_id) = match pane_width {
            w if w < DROP_ID_BELOW => (NARROW, false, false),
            w if w < DROP_TIME_BELOW => (MEDIUM, false, true),
            _ => (WIDE, true, true),
        };
        let palette = *Palette::get(cx);
        let diff = self.file_diff.read(cx);
        let offset = diff.probe().offset.1;
        let marked = diff.marked_line();
        let lines = diff.line_count();
        // (the window is higher than the column: what is below it is clipped)
        let height = f32::from(window.viewport_size().height);
        let first = (offset / LINE_HEIGHT) as u32 + 1;
        let last = (first + (height / LINE_HEIGHT) as u32 + 1).min(lines);
        let mut column = div()
            .id("blame-column")
            .a11y(A11y::group("Who changed each line"))
            .flex_none()
            .w(px(width))
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(palette.diff_gutter_bg)
            .border_r_1()
            .border_color(palette.line)
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = f32::from(event.delta.pixel_delta(px(LINE_HEIGHT)).y);
                this.file_diff.update(cx, |diff, cx| diff.scroll_by(-delta, cx));
                cx.stop_propagation();
            }));
        if lines == 0 {
            return Some(column.into_any_element());
        }
        // What is not known (yet) is set apart from the group above it, and named once nothing more will come.
        let blame = self.blame.read(cx);
        let stopped = !blame.is_running();
        for (from, to) in blame.gaps_in(first, last) {
            let top = ((from - 1) as f32 * LINE_HEIGHT - offset).max(0.0);
            let shown = (to as f32 * LINE_HEIGHT - offset).min(height) - top;
            if shown <= 0.0 {
                continue;
            }
            column = column.child(
                div()
                    .id(("blame-gap", from as usize))
                    .when(stopped, |d| {
                        d.a11y(A11y::text(format!("{}: not looked up", lines_said(from, to - from + 1))))
                    })
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .w_full()
                    .h(px(shown))
                    .overflow_hidden()
                    .when(from > first, |d| d.border_t_1().border_color(palette.line))
                    .when(stopped, |d| {
                        d.child(
                            div()
                                .h(px(LINE_HEIGHT))
                                .flex()
                                .items_center()
                                .px(px(8.0))
                                .text_size(px(12.0))
                                .text_color(palette.text_muted)
                                .child(div().min_w_0().truncate().child("Not looked up")),
                        )
                    })
                    .child(crate::kit::probe(format!("blame:gap:{from}"))),
            );
        }
        for (group, commit) in blame.groups_in(first, last) {
            let top = (group.first_line - 1) as f32 * LINE_HEIGHT - offset;
            let bottom = top + group.lines as f32 * LINE_HEIGHT;
            let shown_top = top.max(0.0);
            let shown = bottom.min(height) - shown_top;
            if shown <= 0.0 {
                continue;
            }
            let label = label_now(commit);
            let lines_said = lines_said(group.first_line, group.lines);
            let name = if commit.uncommitted {
                format!("{lines_said}: not committed")
            } else {
                let ago = if label.ago.is_empty() { "no date" } else { label.ago.as_ref() };
                format!("{lines_said}: {}, {ago}, {}: {}", label.author, label.short_id, label.subject)
            };
            let holds_mark =
                marked.is_some_and(|line| line >= group.first_line && line < group.first_line + group.lines);
            // A click marks the first of the group's lines that is on screen.
            let goes_to = first.max(group.first_line);
            let details = label.details.clone();
            let element = group.first_line as usize;
            let block = div()
                .id(("blame-group", element))
                .a11y(A11y::button(name))
                .absolute()
                .top(px(shown_top))
                .left_0()
                .w_full()
                .h(px(shown))
                .overflow_hidden()
                .cursor_pointer()
                .when(top >= 0.0 && group.first_line > 1, |d| d.border_t_1().border_color(palette.line))
                .when(holds_mark, |d| d.bg(palette.row_selected_inactive))
                .when(!holds_mark, |d| d.hover(move |s| s.bg(palette.row_hover)))
                .tooltip(tip(details))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.focus(&this.file_diff.read(cx).focus_handle(cx), cx);
                    this.file_diff.update(cx, |diff, cx| diff.move_mark_to(goes_to, cx));
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.file_diff.read(cx).focus_handle(cx), cx);
                        this.file_diff.update(cx, |diff, cx| diff.move_mark_to(goes_to, cx));
                        this.open_blame_menu(event.position, window, cx);
                        window.prevent_default();
                    }),
                )
                .child(
                    div()
                        .h(px(LINE_HEIGHT))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .text_size(px(12.0))
                        .when(with_id && !commit.uncommitted, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .w(px(58.0))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(label.short_id.clone()),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(commit.uncommitted, |d| d.text_color(palette.text_muted))
                                .child(label.author.clone()),
                        )
                        .when(with_time, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(label.ago.clone()),
                            )
                        }),
                );
            column = column.child(block.child(crate::kit::probe(format!("blame:group:{element}"))));
        }
        Some(column.into_any_element())
    }

    /// Measures the pane, for the column's width.
    pub(super) fn blame_measure(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ui = self.file_mode.as_ref()?.blame.as_ref()?;
        let width = ui.width.clone();
        let pane = cx.entity();
        Some(
            canvas(
                move |bounds, _, cx| {
                    let now = f32::from(bounds.size.width);
                    if (width.get() - now).abs() > 0.5 {
                        width.set(now);
                        let pane = pane.clone();
                        cx.defer(move |cx| pane.update(cx, |_, cx| cx.notify()));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }

    fn open_blame_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut entries = self.blame_entries(cx);
        if entries.is_empty() {
            return;
        }
        // (no text menu below it, so no separator)
        entries.pop();
        self.context_menu.update(cx, |menu, cx| menu.open_custom(position, Anchor::TopLeft, &entries, window, cx));
    }
}
