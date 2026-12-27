//! A multi-line text box with soft wrapping and its own scrolling (C#: a `TextBox` with `AcceptsReturn` and
//! `TextWrapping="Wrap"`): typing, IME, selection by keys and mouse, the clipboard, Up and Down through the visual
//! lines. Enter inserts a new line; Tab is left to the dialog (it moves focus); Esc and Ctrl+Enter reach the dialog.
//! Adapted from `text_input.rs`, which holds the single-line field.
//!
//! Accessibility: a multi-line text input named by `label` (required: C#'s `AutomationProperties.Name`), with the text
//! as its value; a screen reader can set the value. Caret and selection are not exposed yet (as in `TextInput`).

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, InteractiveElement as _, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Style, Styled as _, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::a11y::{A11y, AccessibleExt as _};
use crate::assets::{MONO_FONT, UI_FONT};
use crate::palette::Palette;

actions!(
    sg_area,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Newline
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings(cfg!(target_os = "macos")));
}

/// The area's keys, per platform as the single-line field's (`text_input::bind_keys`): Select all and the clipboard
/// on Ctrl, or Cmd on macOS, where Ctrl+A is the line start and Ctrl+E the line end.
fn bindings(mac: bool) -> Vec<gpui::KeyBinding> {
    use gpui::KeyBinding;
    let ctx = Some("SgTextArea");
    let mut keys = vec![
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("enter", Newline, ctx),
    ];
    if mac {
        keys.extend([
            KeyBinding::new("cmd-a", SelectAll, ctx),
            KeyBinding::new("cmd-v", Paste, ctx),
            KeyBinding::new("cmd-c", Copy, ctx),
            KeyBinding::new("cmd-x", Cut, ctx),
            KeyBinding::new("ctrl-a", Home, ctx),
            KeyBinding::new("ctrl-e", End, ctx),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-a", SelectAll, ctx),
            KeyBinding::new("ctrl-v", Paste, ctx),
            KeyBinding::new("ctrl-c", Copy, ctx),
            KeyBinding::new("ctrl-x", Cut, ctx),
        ]);
    }
    keys
}

#[cfg(test)]
mod key_tests {
    use gpui::Keystroke;

    fn bound(mac: bool, typed: &'static str) -> Option<&'static str> {
        let typed = [Keystroke::parse(typed).unwrap()];
        super::bindings(mac)
            .iter()
            .find(|binding| binding.match_keystrokes(&typed) == Some(false))
            .map(|binding| binding.action().name())
    }

    #[test]
    fn ctrl_a_selects_all_except_on_the_mac_where_it_is_the_line_start_and_ctrl_e_its_end() {
        assert_eq!(bound(false, "ctrl-a"), Some("sg_area::SelectAll"));
        assert_eq!(bound(false, "ctrl-e"), None);
        assert_eq!(bound(true, "ctrl-a"), Some("sg_area::Home"));
        assert_eq!(bound(true, "ctrl-e"), Some("sg_area::End"));
        assert_eq!(bound(true, "cmd-a"), Some("sg_area::SelectAll"));
        assert_eq!(bound(true, "ctrl-c"), None);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextAreaEvent {
    Changed,
}

/// How tall the area is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AreaHeight {
    /// Grows with its text between the two heights, then scrolls (`MinHeight`, `MaxHeight`).
    Between(f32, f32),
    /// Fills the height its parent gives it.
    Fill,
}

pub struct TextArea {
    focus: FocusHandle,
    content: SharedString,
    label: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    mono: bool,
    font_size: f32,
    padding: (f32, f32),
    /// The right padding when it differs from the horizontal one (room for a button in the corner).
    padding_right: Option<f32>,
    height: AreaHeight,
    disabled: bool,
    is_selecting: bool,
    /// The x the caret keeps while Up and Down pass through shorter lines.
    preferred_x: Option<Pixels>,
    scroll: ScrollHandle,
    reveal_caret: bool,
    last_lines: Vec<WrappedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextArea {
    /// `label` is the accessible name (the label above the box); `placeholder` shows while it is empty.
    pub fn new(label: impl Into<SharedString>, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            label: label.into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            mono: false,
            font_size: 13.,
            padding: (8., 4.),
            padding_right: None,
            height: AreaHeight::Between(56., 200.),
            disabled: false,
            is_selecting: false,
            preferred_x: None,
            scroll: ScrollHandle::new(),
            reveal_caret: false,
            last_lines: Vec::new(),
            last_bounds: None,
            last_line_height: px(18.),
        }
    }

    /// The code font at 12.5 px (`TextBox.mono`).
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self.font_size = 12.5;
        self
    }

    /// Horizontal and vertical padding inside the frame.
    pub fn padding(mut self, horizontal: f32, vertical: f32) -> Self {
        self.padding = (horizontal, vertical);
        self
    }

    /// A wider right padding than the horizontal one (C#: `Padding="8,8,32,8"` under a corner button).
    pub fn padding_right(mut self, right: f32) -> Self {
        self.padding_right = Some(right);
        self
    }

    pub fn height(mut self, height: AreaHeight) -> Self {
        self.height = height;
        self
    }

    pub fn set_height(&mut self, height: AreaHeight, cx: &mut Context<Self>) {
        self.height = height;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.focus = self.focus.clone().tab_stop(!disabled);
            cx.notify();
        }
    }

    /// Puts `text` in the box without telling the owner; the caret goes to the end.
    pub fn sync_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.content.as_ref() != text {
            self.content = text.to_string().into();
            self.selected_range = self.content.len()..self.content.len();
            self.marked_range = None;
            cx.notify();
        }
    }

    /// Puts the caret (no selection) at the byte `offset`, or the end of the text when that is beyond it.
    pub fn set_caret(&mut self, offset: usize, cx: &mut Context<Self>) {
        let mut offset = offset.min(self.content.len());
        while !self.content.is_char_boundary(offset) {
            offset -= 1;
        }
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify();
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.content.as_ref() != text {
            self.sync_text(text, cx);
            cx.emit(TextAreaEvent::Changed);
        }
    }

    fn font(&self) -> gpui::Font {
        gpui::font(if self.mono { MONO_FONT } else { UI_FONT })
    }

    fn line_height(&self) -> Pixels {
        px((self.font_size * 1.4).round())
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    // ----------------------------------------------------------------------------------------------------------
    // Layout queries (against the lines of the last frame)

    fn wrapped_height(&self, line: &WrappedLine) -> Pixels {
        self.last_line_height * (line.wrap_boundaries().len() + 1) as f32
    }

    /// The position of byte `offset` relative to the text's top left, from the last layout.
    fn position_of(&self, offset: usize) -> Point<Pixels> {
        let mut y = px(0.);
        let mut start = 0;
        for line in &self.last_lines {
            let end = start + line.len();
            if offset <= end {
                let local = line.position_for_index(offset - start, self.last_line_height).unwrap_or_default();
                return point(local.x, y + local.y);
            }
            y += self.wrapped_height(line);
            start = end + 1;
        }
        point(px(0.), y)
    }

    /// The byte offset closest to `position` (relative to the text's top left).
    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let mut y = px(0.);
        let mut start = 0;
        for line in &self.last_lines {
            let height = self.wrapped_height(line);
            if position.y < y + height {
                let local = point(position.x, position.y - y);
                let index = match line.closest_index_for_position(local, self.last_line_height) {
                    Ok(index) | Err(index) => index,
                };
                return start + index.min(line.len());
            }
            y += height;
            start += line.len() + 1;
        }
        self.content.len()
    }

    // ----------------------------------------------------------------------------------------------------------
    // Editing

    fn move_to(&mut self, offset: usize, keep_x: bool, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        if !keep_x {
            self.preferred_x = None;
        }
        self.reveal_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, keep_x: bool, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        if !keep_x {
            self.preferred_x = None;
        }
        self.reveal_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(idx, _)| (idx < offset).then_some(idx)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    /// The offset one visual line up or down from the caret, keeping the column.
    fn vertical_target(&mut self, delta: isize) -> usize {
        let caret = self.position_of(self.cursor_offset());
        let x = *self.preferred_x.get_or_insert(caret.x);
        let target_y = caret.y + self.last_line_height * delta as f32 + self.last_line_height / 2.;
        if target_y < px(0.) {
            return 0;
        }
        self.offset_at(point(x, target_y))
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(target, false, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.selected_range.is_empty() {
            self.next_boundary(self.selected_range.end)
        } else {
            self.selected_range.end
        };
        self.move_to(target, false, window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(-1);
        self.move_to(target, true, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(1);
        self.move_to(target, true, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), false, window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), false, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(-1);
        self.select_to(target, true, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(1);
        self.select_to(target, true, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, false, window, cx);
        self.select_to(self.content.len(), false, window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.position_of(self.cursor_offset());
        let target = self.offset_at(point(px(0.), caret.y + self.last_line_height / 2.));
        self.move_to(target, false, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.position_of(self.cursor_offset());
        let target = self.offset_at(point(px(100_000.), caret.y + self.last_line_height / 2.));
        self.move_to(target, false, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let previous = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == previous {
                return;
            }
            self.select_to(previous, false, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, false, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\r\n", "\n").replace('\r', "\n"), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn text_position(&self, window_position: Point<Pixels>) -> Point<Pixels> {
        let Some(bounds) = self.last_bounds else { return Point::default() };
        point(window_position.x - bounds.left(), window_position.y - bounds.top())
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        window.focus(&self.focus, cx);
        let offset = self.offset_at(self.text_position(event.position));
        if event.modifiers.shift {
            self.select_to(offset, false, window, cx);
        } else {
            self.move_to(offset, false, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let offset = self.offset_at(self.text_position(event.position));
            self.select_to(offset, false, window, cx);
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    /// Keeps the caret in view: called after a paint, with the scroll container's state.
    fn scroll_caret_into_view(&mut self, window: &mut Window) {
        let caret = self.position_of(self.cursor_offset());
        let viewport = self.scroll.bounds();
        let Some(text_bounds) = self.last_bounds else { return };
        if viewport.size.height <= px(0.) {
            return;
        }
        let top_in_view = text_bounds.top() + caret.y - viewport.top();
        let bottom_in_view = top_in_view + self.last_line_height;
        let offset = self.scroll.offset();
        let new_y = if top_in_view < px(0.) {
            Some(offset.y - top_in_view)
        } else if bottom_in_view > viewport.size.height {
            Some(offset.y - (bottom_in_view - viewport.size.height))
        } else {
            None
        };
        if let Some(y) = new_y {
            self.scroll.set_offset(point(offset.x, y.min(px(0.))));
            window.refresh();
        }
    }
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected_range), reversed: self.selection_reversed })
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.preferred_x = None;
        self.reveal_caret = true;
        window.notify_text_input_changed(&self.focus);
        cx.emit(TextAreaEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.reveal_caret = true;
        window.notify_text_input_changed(&self.focus);
        cx.emit(TextAreaEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start = self.position_of(range.start);
        let end = self.position_of(range.end);
        Some(Bounds::from_corners(
            point(bounds.left() + start.x, bounds.top() + start.y),
            point(bounds.left() + end.x, bounds.top() + end.y + self.last_line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let utf8_index = self.offset_at(self.text_position(point));
        Some(self.offset_to_utf16(utf8_index))
    }
}

/// The text itself: measures its wrapped height, paints the selection, the lines and the caret.
struct AreaElement {
    area: Entity<TextArea>,
}

struct AreaPrepaint {
    lines: Vec<WrappedLine>,
    line_height: Pixels,
    width: Pixels,
}

fn shape(
    window: &Window,
    text: &SharedString,
    font: &gpui::Font,
    font_size: Pixels,
    color: gpui::Hsla,
    marked: Option<&Range<usize>>,
    width: Pixels,
) -> Vec<WrappedLine> {
    let base = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = match marked {
        Some(marked) if marked.end <= text.len() && marked.start < marked.end => vec![
            TextRun { len: marked.start, ..base.clone() },
            TextRun {
                len: marked.end - marked.start,
                underline: Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
                ..base.clone()
            },
            TextRun { len: text.len() - marked.end, ..base },
        ],
        _ => vec![base],
    };
    window
        .text_system()
        .shape_text(text.clone(), font_size, &runs, Some(width.max(px(8.))), None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

impl gpui::Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = AreaPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let (text, font, font_size, line_height) = {
            let area = self.area.read(cx);
            let shown = if area.content.is_empty() { area.placeholder.clone() } else { area.content.clone() };
            (shown, area.font(), px(area.font_size), area.line_height())
        };
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.min_size.width = px(0.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.unwrap_or(match available.width {
                gpui::AvailableSpace::Definite(width) => width,
                _ => px(400.),
            });
            let lines = shape(window, &text, &font, font_size, gpui::black(), None, width);
            let rows: usize = lines.iter().map(|line| line.wrap_boundaries().len() + 1).sum::<usize>().max(1);
            gpui::Size { width, height: known.height.unwrap_or(line_height * rows as f32) }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> AreaPrepaint {
        let palette = *Palette::get(cx);
        let area = self.area.read(cx);
        let (shown, color, marked) = if area.content.is_empty() {
            (area.placeholder.clone(), palette.text_subtle, None)
        } else {
            let color = if area.disabled { palette.text_disabled } else { palette.text };
            (area.content.clone(), color, area.marked_range.clone())
        };
        let lines = shape(window, &shown, &area.font(), px(area.font_size), color, marked.as_ref(), bounds.size.width);
        AreaPrepaint { lines, line_height: area.line_height(), width: bounds.size.width }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut AreaPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let palette = *Palette::get(cx);
        let focus = self.area.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.area.clone()), cx);
        let line_height = prepaint.line_height;
        let (selection, empty, caret_offset) = {
            let area = self.area.read(cx);
            (area.selected_range.clone(), area.content.is_empty(), area.cursor_offset())
        };
        let focused = focus.is_focused(window);
        let lines = std::mem::take(&mut prepaint.lines);
        // The selection, row by row (a wrapped line is several rows).
        if !selection.is_empty() && !empty {
            let mut start = 0;
            let mut y = bounds.top();
            for line in &lines {
                let end = start + line.len();
                if selection.start <= end && selection.end >= start {
                    let from = selection.start.saturating_sub(start).min(line.len());
                    let to = selection.end.saturating_sub(start).min(line.len());
                    let a = line.position_for_index(from, line_height).unwrap_or_default();
                    let b = line.position_for_index(to, line_height).unwrap_or_default();
                    let rows = line.wrap_boundaries().len() + 1;
                    for row in 0..rows {
                        let row_y = row as f32 * line_height;
                        if row_y < a.y || row_y > b.y {
                            continue;
                        }
                        let left = if row_y == a.y { a.x } else { px(0.) };
                        let right = if row_y == b.y { b.x } else { prepaint.width };
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(bounds.left() + left, y + row_y),
                                point(bounds.left() + right.max(left + px(3.)), y + row_y + line_height),
                            ),
                            palette.selection_bg,
                        ));
                    }
                }
                y += line_height * (line.wrap_boundaries().len() + 1) as f32;
                start = end + 1;
            }
        }
        let mut y = bounds.top();
        for line in &lines {
            let _ = line.paint(point(bounds.left(), y), line_height, gpui::TextAlign::Left, None, window, cx);
            y += line_height * (line.wrap_boundaries().len() + 1) as f32;
        }
        // The caret, from the layout just made (with an empty text the placeholder is shaped: the caret is at 0).
        if focused && selection.is_empty() {
            let mut start = 0;
            let mut y = bounds.top();
            for line in &lines {
                let end = start + line.len();
                if empty || caret_offset <= end {
                    let local = if empty {
                        Point::default()
                    } else {
                        line.position_for_index(caret_offset - start, line_height).unwrap_or_default()
                    };
                    let position = point(bounds.left() + local.x, y + local.y);
                    window.paint_quad(fill(Bounds::new(position, size(px(1.), line_height)), palette.accent));
                    break;
                }
                y += line_height * (line.wrap_boundaries().len() + 1) as f32;
                start = end + 1;
            }
        }
        let reveal = self.area.update(cx, |area, _| {
            // With no text the placeholder was shaped: keep nothing, the caret sits at the start.
            area.last_lines = if empty { Vec::new() } else { lines };
            area.last_bounds = Some(bounds);
            area.last_line_height = line_height;
            std::mem::take(&mut area.reveal_caret)
        });
        if reveal {
            self.area.update(cx, |area, _| area.scroll_caret_into_view(window));
        }
    }
}

impl Render for TextArea {
    /// The frame (surface, border, focus colour) with the scrolling text inside.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let focused = self.focus.is_focused(window);
        let (bg, border) = if self.disabled {
            (palette.panel_alt_bg, palette.line)
        } else if focused {
            (palette.field_bg, palette.focus_ring)
        } else {
            (palette.field_bg, palette.line_strong)
        };
        let (horizontal, vertical) = self.padding;
        let scroll = self.scroll.clone();
        let this = cx.entity().downgrade();
        div()
            .id("text-area")
            .a11y(
                A11y::text_area(self.label.clone(), self.content.clone())
                    .placeholder(self.placeholder.clone())
                    .disabled(self.disabled),
            )
            .on_a11y_action(gpui::AccessibleAction::SetValue, move |data, _window, cx| {
                if let Some(gpui::accesskit::ActionData::Value(value)) = data {
                    let value = value.to_string();
                    this.update(cx, |area, cx| {
                        if !area.disabled {
                            area.set_text(&value, cx);
                        }
                    })
                    .ok();
                }
            })
            .key_context("SgTextArea")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .relative()
            .w_full()
            .rounded(px(6.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .children(focused.then(crate::kit::reveal))
            .overflow_hidden()
            .text_size(px(self.font_size))
            .when(self.mono, |d| d.font_family(MONO_FONT))
            .map(|d| match self.height {
                AreaHeight::Between(min, max) => d.min_h(px(min)).max_h(px(max)),
                AreaHeight::Fill => d.h_full(),
            })
            .child(
                div().id("text-area-scroll").size_full().overflow_y_scroll().track_scroll(&scroll).child(
                    div()
                        .pl(px(horizontal))
                        .pr(px(self.padding_right.unwrap_or(horizontal)))
                        .py(px(vertical))
                        .child(AreaElement { area: cx.entity() }),
                ),
            )
            .children(
                crate::controls::field::scroll_thumb(&self.scroll, &palette)
                    .map(|thumb| div().absolute().top_0().right_0().bottom_0().w(px(10.)).child(thumb)),
            )
    }
}
