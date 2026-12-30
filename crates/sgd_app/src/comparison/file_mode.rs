//! A whole file in place of the comparison (blame, and a match of "Find in files"): its own drawn diff in whole-file
//! mode under a header with Back, so that the comparison beneath keeps its scroll position and its selection.
//! It is closed by Back, by Esc, and by another file being selected.

use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, SharedString, Window, div,
    prelude::*, px,
};
use sgd_core::{DiffRequest, Git, RepositoryLocation};
use sgd_workspace::file_view::{FileRequest, FileState, FileView, FileViewEvent, mark_columns};

use super::blame::BlameUi;
use super::view::{DiffEvent, DiffView};
use super::{ComparisonPane, split_path};
use crate::controls::a11y;
use crate::palette::Palette;
use crate::views::sidebar_pane::back_button;

/// What the header of a file view says.
#[derive(Debug, Clone)]
pub struct FileHead {
    /// The name of the button that returns to the comparison ("Back to changes").
    pub back: &'static str,
    /// As of when ("as of a1b2c3d · subject").
    pub as_of: SharedString,
    /// Where the keyboard goes when the view closes. None: to the comparison beneath, which is then drawn again.
    pub keyboard: Option<FocusHandle>,
}

/// The file and commit a comparison is of.
type Subject = Option<(String, Option<String>, Option<String>)>;

fn subject(request: Option<&DiffRequest>) -> Subject {
    request.map(|request| (request.path.clone(), request.commit.clone(), request.parent.clone()))
}

/// Present while a file is shown.
pub(super) struct FileMode {
    pub(super) head: FileHead,
    /// What the caller wants marked: lines from 1 and byte ranges in them.
    marks: Vec<(u32, Range<usize>)>,
    /// The column of names beside the lines and what goes with it.
    pub(super) blame: Option<BlameUi>,
    /// The comparison it was opened over.
    over: Subject,
}

impl ComparisonPane {
    /// The reader and the drawn text of the pane's file view (made with the pane).
    pub(super) fn new_file_parts(cx: &mut Context<Self>) -> (Entity<FileView>, Entity<DiffView>) {
        let file = cx.new(|_| FileView::default());
        let diff = cx.new(|cx| {
            let mut diff = DiffView::new(cx);
            diff.set_whole_file();
            diff
        });
        cx.subscribe(&file, |this, _, event: &FileViewEvent, cx| this.on_file(*event, cx)).detach();
        cx.subscribe(&diff, |_, _, event: &DiffEvent, cx| {
            if matches!(event, DiffEvent::Viewport | DiffEvent::ViewportChanged | DiffEvent::Marked) {
                cx.notify();
            }
        })
        .detach();
        let pane = cx.weak_entity();
        diff.update(cx, |diff, _| {
            diff.set_context_menu_handler(Box::new(move |position, side, has_selection, window, cx| {
                pane.update(cx, |pane, cx| pane.open_context_menu(position, side, has_selection, window, cx)).ok();
            }));
        });
        (file, diff)
    }

    /// The drawn text that is on screen: the file's while one is shown, else the comparison's.
    pub(super) fn active_diff(&self) -> &Entity<DiffView> {
        if self.file_mode.is_some() { &self.file_diff } else { &self.diff }
    }

    pub fn file_view(&self) -> &Entity<FileView> {
        &self.file
    }

    pub fn shows_file(&self) -> bool {
        self.file_mode.is_some()
    }

    /// Shows a whole file in place of the comparison and puts the keyboard on it.
    pub fn show_file(
        &mut self,
        git: Git,
        location: RepositoryLocation,
        request: FileRequest,
        head: FileHead,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_mode(head, window, cx);
        self.file.update(cx, |file, cx| file.open(git, location, request, cx));
    }

    /// The pane's side of a file view; the caller gives the reader its file.
    pub(super) fn open_file_mode(&mut self, head: FileHead, window: &mut Window, cx: &mut Context<Self>) {
        let over = subject(self.workflow.read(cx).request());
        self.drop_find(cx);
        self.file_mode = Some(FileMode { head, over, marks: Vec::new(), blame: None });
        self.blame.update(cx, |blame, cx| blame.close(cx));
        window.focus(&self.file_diff.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Marks places of the file that is shown, such as every match of a search: each is a line (from 1) and a range of
    /// bytes in that line, taken without its "\n" (bytes that are not UTF-8 replaced as `String::from_utf8_lossy` does).
    /// Call it after [`Self::show_file`]; the marks stay until the file view closes or shows another file.
    pub fn mark_in_file(&mut self, marks: Vec<(u32, Range<usize>)>, cx: &mut Context<Self>) {
        if let Some(mode) = &mut self.file_mode {
            mode.marks = marks;
            self.draw_marks(cx);
        }
    }

    /// Hands the marks to the drawn text, once it is there.
    fn draw_marks(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = &self.file_mode else { return };
        let FileState::Shown { text, .. } = self.file.read(cx).state() else { return };
        let marks = mark_columns(text, &mode.marks);
        self.file_diff.update(cx, |diff, cx| diff.set_highlights(marks, cx));
    }

    /// Back to the comparison, or to what the view was opened from.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mode) = &self.file_mode {
            let keyboard = mode.head.keyboard.clone();
            let held = self.file_diff.read(cx).focus_handle(cx).is_focused(window);
            self.drop_file(cx);
            if held || window.focused(cx).is_none() {
                match keyboard {
                    Some(home) => window.focus(&home, cx),
                    None => self.focus(window, cx),
                }
            }
        }
    }

    fn drop_file(&mut self, cx: &mut Context<Self>) {
        self.drop_find(cx);
        self.file_mode = None;
        self.blame.update(cx, |blame, cx| blame.close(cx));
        self.file.update(cx, |file, cx| file.close(cx));
        self.file_diff.update(cx, |diff, cx| {
            diff.set_line_keys(false);
            diff.set_document(None, false, cx);
        });
        cx.notify();
    }

    /// Another file or another commit is being compared: the file view is of something that is not selected any more.
    pub(super) fn follow_selection(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = &self.file_mode else { return };
        if subject(self.workflow.read(cx).request()) != mode.over {
            self.drop_file(cx);
        }
    }

    fn on_file(&mut self, event: FileViewEvent, cx: &mut Context<Self>) {
        let file = self.file.read(cx);
        let line = file.request().and_then(|request| request.line);
        match (event, file.state().clone()) {
            (FileViewEvent::Changed, FileState::Shown { document, tokens, .. }) => {
                let top = self.file_mode.as_mut().and_then(|mode| mode.blame.as_mut()).and_then(|ui| ui.top.take());
                self.file_diff.update(cx, |diff, cx| {
                    // (lines that were on screen are these lines as they were before: the place in them stays)
                    let kept = diff.marked_line();
                    let again = diff.line_count() > 0;
                    diff.set_document(Some(document.clone()), true, cx);
                    if let Some(tokens) = tokens {
                        diff.set_tokens(&document, tokens, cx);
                    }
                    match (again, line, top) {
                        (true, ..) => diff.keep_mark(kept),
                        (false, None, Some(top)) => diff.start_at(top),
                        (false, line, _) => diff.mark_line(line, cx),
                    }
                });
                self.draw_marks(cx);
            }
            (FileViewEvent::Changed, state) => {
                self.file_diff.update(cx, |diff, cx| diff.set_document(None, false, cx));
                // (no lines can be shown: nobody would see who changed them)
                if self.shows_blame() && matches!(state, FileState::Message(_)) {
                    self.blame.update(cx, |blame, cx| blame.give_up(cx));
                }
            }
            (FileViewEvent::Coloured, FileState::Shown { document, tokens: Some(tokens), .. }) => {
                self.file_diff.update(cx, |diff, cx| diff.set_tokens(&document, tokens, cx));
            }
            (FileViewEvent::Coloured, _) => {}
        }
        if event == FileViewEvent::Changed {
            self.search_again(cx);
        }
        cx.notify();
    }

    pub(super) fn render_file(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = *Palette::get(cx);
        let Some(mode) = &self.file_mode else { return div().into_any_element() };
        let head = mode.head.clone();
        let path = self.file.read(cx).request().map(|request| request.path.clone()).unwrap_or_default();
        let message = match self.file.read(cx).state() {
            FileState::Message(message) => Some(message.clone()),
            _ => None,
        };
        let find = self.find_bar(window, cx);
        let column = self.blame_column(window, cx);
        let measure = self.blame_measure(cx);
        let notice = self.blame_notice(&palette, cx);
        let content = match message {
            Some(message) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .px(px(16.0))
                .child(
                    div()
                        .max_w_full()
                        .relative()
                        .text_center()
                        .text_size(px(13.0))
                        .text_color(palette.text_muted)
                        .child(crate::kit::probe("file:message"))
                        .child(a11y::text("file-message", message)),
                )
                .into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .children(column)
                .child(div().flex_1().min_w_0().h_full().relative().child(self.file_diff.clone()))
                .into_any_element(),
        };
        div()
            .id("file-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.surface_bg)
            .text_color(palette.text)
            .relative()
            // Esc goes back, once the text and the find bar had no use for it.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.blame_key(event, window, cx) {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    this.go_back(window, cx);
                    cx.stop_propagation();
                }
            }))
            .children(measure)
            .child(self.render_file_head(&head, &path, &palette, window, cx))
            .child(div().h(px(1.0)).w_full().bg(palette.line))
            .children(notice)
            .children(find)
            .child(content)
            .child(self.context_menu.clone())
            .into_any_element()
    }

    /// 40 px: Back, the file's name and folder, as of when, and a blame's toggle.
    fn render_file_head(
        &self,
        head: &FileHead,
        path: &str,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (name, directory) = split_path(path);
        let pane = cx.weak_entity();
        let deeper = self.shows_blame() && self.blame.read(cx).can_go_back();
        let back_name = if deeper { "Back to the later version" } else { head.back };
        let back = back_button("file-back", back_name, palette, move |window: &mut Window, cx: &mut App| {
            pane.update(cx, |pane, cx| pane.go_back(window, cx)).ok();
        });
        let as_of = if self.shows_blame() { self.blame_as_of(cx) } else { head.as_of.clone() };
        let toggle = self.blame_toggle(palette, window, cx);
        div()
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .overflow_hidden()
            .child(back)
            .child(
                div()
                    .id("file-head-name")
                    .min_w(px(40.0))
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(13.0))
                    .tooltip(crate::kit::tip(path.to_string()))
                    .relative()
                    .child(crate::kit::probe("file:name"))
                    .child(a11y::text("file-head-name-text", name.to_string())),
            )
            .children((!directory.is_empty()).then(|| {
                div()
                    .min_w(px(20.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_muted)
                    .child(a11y::text("file-head-folder", directory.to_string()))
            }))
            .child(
                div()
                    .id("file-head-as-of")
                    .flex_1()
                    .min_w(px(60.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .tooltip(crate::kit::tip(as_of.clone()))
                    .relative()
                    .child(crate::kit::probe("file:as-of"))
                    .child(a11y::text("file-head-as-of-text", as_of)),
            )
            .children(toggle)
            .into_any_element()
    }
}
