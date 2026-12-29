//! A single-line text field (adapted from GPUI's `input` example): typing, selection, clipboard, IME. Emits
//! `TextInputEvent`s; the owner reads `text()`.
//!
//! Accessibility: a text input whose name is its `label` (C#: `AutomationProperties.Name`, the field's label), or the
//! placeholder when there is no label (the search boxes, whose placeholder says what they search); its value is the
//! text, and a screen reader (or voice control) can set it. The caret and selection are not exposed yet (that needs
//! AccessKit text runs), so readers do not follow the caret.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    PaintQuad, Pixels, Point, ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use sgd_workspace::secret::{Secret, wipe_string};
use unicode_segmentation::UnicodeSegmentation;

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::editing::{self, Change, Edit, EditField, History, Press, Selected};
use crate::palette::Palette;

actions!(sg_input, [Confirm, Cancel]);

/// The key contexts of a field and of a secret one.
const FIELD: &str = "SgInput";
const SECRET_FIELD: &str = "SgSecretInput";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings(cfg!(target_os = "macos")));
}

/// Enter and Escape beside the editing keys every field has (`controls::editing`).
fn bindings(mac: bool) -> Vec<KeyBinding> {
    let mut keys = Vec::new();
    for (field, secret) in [(FIELD, false), (SECRET_FIELD, true)] {
        keys.extend(editing::bindings(field, secret, mac));
        keys.push(KeyBinding::new("enter", Confirm, Some(field)));
        keys.push(KeyBinding::new("escape", Cancel, Some(field)));
    }
    keys
}

/// What a secret field paints for each character.
const BULLET: &str = "\u{2022}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    Changed,
    Confirm,
    Cancel,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    /// A secret field (a password, a passphrase, a token) keeps its text here, not in `content`: one buffer of fixed
    /// capacity, edited in place and overwritten when it is cleared or dropped. It paints one bullet per character,
    /// tells assistive technology and text services nothing, and copies nothing out.
    secret: Option<Secret>,
    /// The person asked to see what they type in a secret field. It is painted then; everything else stays as above.
    revealed: bool,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// How far the line is moved left, so that the caret of a text longer than the field stays in sight.
    scroll: Pixels,
    press: Press,
    history: History,
    /// A disabled field shows its text in the disabled colour and takes no input and no focus by Tab.
    disabled: bool,
    /// The accessible name (the placeholder when empty) and help text.
    label: SharedString,
    help: SharedString,
    /// Whether the last frame had the focus (a field the dialog host focuses selects its text, as Avalonia does).
    had_focus: bool,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        TextInput {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            secret: None,
            revealed: false,
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll: px(0.),
            press: Press::default(),
            history: History::default(),
            disabled: false,
            label: SharedString::default(),
            help: SharedString::default(),
            had_focus: false,
        }
    }

    /// Makes this a secret field (see `secret`). Call it before the field gets text.
    pub fn secret(mut self) -> Self {
        self.secret = Some(Secret::new());
        self
    }

    /// Shows or hides the text of a secret field.
    pub fn set_revealed(&mut self, revealed: bool, cx: &mut Context<Self>) {
        if self.revealed != revealed {
            self.revealed = revealed;
            cx.notify();
        }
    }

    pub fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    /// A copy of a secret field's text for the one call that needs it (an empty secret for a normal field).
    pub fn take_secret(&self) -> Secret {
        match &self.secret {
            Some(secret) => secret.clone(),
            None => Secret::new(),
        }
    }

    /// Overwrites a secret field's text and the selection (the dialog closed, or the answer was given).
    pub fn clear_secret(&mut self, cx: &mut Context<Self>) {
        if let Some(secret) = &mut self.secret {
            secret.clear();
            self.selected_range = 0..0;
            self.marked_range = None;
            cx.notify();
        }
    }

    /// The text, whichever way it is kept. A secret field's text is read through `take_secret`, never here.
    fn txt(&self) -> &str {
        match &self.secret {
            Some(secret) => secret.expose(),
            None => &self.content,
        }
    }

    /// Replaces `range` with `new_text` and returns how many bytes went in (a secret field takes no more than its
    /// capacity).
    fn splice(&mut self, range: Range<usize>, new_text: &str) -> usize {
        if let Some(secret) = &mut self.secret {
            return secret.replace_range(range, new_text);
        }
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        new_text.len()
    }

    /// The text painted: the content, or one bullet per user-perceived character in a secret field.
    fn displayed(&self) -> SharedString {
        match &self.secret {
            Some(secret) if self.revealed => secret.expose().to_string().into(),
            Some(secret) if !secret.is_empty() => BULLET.repeat(secret.expose().graphemes(true).count()).into(),
            Some(_) => "".into(),
            None => self.content.clone(),
        }
    }

    /// Where `offset` (in the text) is in what is painted.
    fn displayed_offset(&self, offset: usize) -> usize {
        match &self.secret {
            Some(secret) if !self.revealed => {
                secret.expose()[..offset.min(secret.len())].graphemes(true).count() * BULLET.len()
            }
            _ => offset,
        }
    }

    /// The reverse of `displayed_offset`: the text offset of a painted one.
    fn text_offset(&self, displayed: usize) -> usize {
        match &self.secret {
            Some(secret) if !self.revealed => {
                let count = displayed / BULLET.len();
                secret.expose().grapheme_indices(true).nth(count).map(|(index, _)| index).unwrap_or(secret.len())
            }
            _ => displayed,
        }
    }

    /// The accessible name: the label shown above the field (C#: `AutomationProperties.Name`). Without one, the
    /// placeholder names the field.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn set_label(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        let label = label.into();
        if self.label != label {
            self.label = label;
            cx.notify();
        }
    }

    /// The help text a screen reader reads after the name and value (the hint or error under the field).
    pub fn set_help(&mut self, help: impl Into<SharedString>, cx: &mut Context<Self>) {
        let help = help.into();
        if self.help != help {
            self.help = help;
            cx.notify();
        }
    }

    /// The name a screen reader says: the label, else the placeholder.
    pub fn accessible_name(&self) -> &SharedString {
        if self.label.is_empty() { &self.placeholder } else { &self.label }
    }

    /// A field in a dialog is reached by Tab (the window's own search boxes are not).
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.focus_handle = self.focus_handle.clone().tab_stop(tab_stop);
        self
    }

    pub fn focus_handle_ref(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Disables or enables the field (a dialog's busy state and a field's `enabled` flag).
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.focus_handle = self.focus_handle.clone().tab_stop(!disabled);
            cx.notify();
        }
    }

    /// Puts `text` in the field without telling the owner (the owner changed its own model): the caret goes to the end,
    /// and Undo begins anew.
    pub fn sync_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.txt() != text {
            self.replace_all(text);
            self.selected_range = self.txt().len()..self.txt().len();
            self.marked_range = None;
            cx.notify();
        }
    }

    /// The text; empty for a secret field (read that with `take_secret`).
    pub fn text(&self) -> &str {
        if self.secret.is_some() { "" } else { &self.content }
    }

    pub fn is_empty(&self) -> bool {
        self.txt().is_empty()
    }

    fn replace_all(&mut self, text: &str) {
        let end = self.txt().len();
        self.splice(0..end, text);
        self.history.clear();
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_all(text);
        self.selected_range = self.txt().len()..self.txt().len();
        self.marked_range = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn confirm(&mut self, _: &Confirm, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Confirm);
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Cancel);
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A click focuses the box itself (a focusable ancestor must not take the focus on the way).
        window.focus(&self.focus_handle, cx);
        let offset = self.index_for_mouse_position(event.position);
        editing::pressed(self, offset, event.click_count, event.modifiers.shift, window, cx);
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        editing::dragged(self, self.index_for_mouse_position(event.position), window, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.txt().is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else {
            return 0;
        };
        self.text_offset(line.closest_index_for_x(position.x - bounds.left() + self.scroll))
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.txt().chars() {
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
        for ch in self.txt().chars() {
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

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }
}

impl EditField for TextInput {
    fn edited_text(&self) -> &str {
        self.txt()
    }

    fn selected(&self) -> Selected {
        (self.selected_range.clone(), self.selection_reversed)
    }

    fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    fn line_edge(&self, end: bool) -> usize {
        if end { self.txt().len() } else { 0 }
    }

    fn select(&mut self, (range, reversed): Selected, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = range;
        self.selection_reversed = reversed;
        self.history.close();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn press(&mut self) -> &mut Press {
        &mut self.press
    }

    fn edit(&mut self, kind: Edit, range: Range<usize>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let (at, before) = (range.start, self.selected());
        // What was typed in a secret field is kept nowhere else.
        let removed = self.secret.is_none().then(|| self.content[range.clone()].to_string());
        let inserted = self.splice(range, text);
        if let Some(removed) = removed {
            self.history.edited(kind, at, &removed, text, before, editing::now(cx));
        }
        self.selected_range = at + inserted..at + inserted;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn paste(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.marked_range.clone().unwrap_or(self.selected_range.clone());
        if self.secret.is_some() {
            // A pasted secret has no line breaks (a copied token often ends with one); the copy made here is wiped.
            let line: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
            self.edit(Edit::Whole, range, &line, window, cx);
            wipe_string(line);
        } else {
            self.edit(Edit::Whole, range, &text.replace('\n', " "), window, cx);
        }
    }

    fn history(&mut self) -> Option<&mut History> {
        (!self.disabled && self.secret.is_none()).then_some(&mut self.history)
    }

    fn restore(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        self.splice(change.range, &change.text);
        (self.selected_range, self.selection_reversed) = change.selected;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.secret.is_some() {
            return None;
        }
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
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.txt().encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.edit(if new_text.is_empty() { Edit::Deleted } else { Edit::Typed }, range, new_text, window, cx);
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
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let before = self.selected();
        let removed = self.secret.is_none().then(|| self.content[range.clone()].to_string());
        let inserted = self.splice(range.clone(), new_text);
        if let Some(removed) = removed {
            self.history.edited(Edit::Composed, range.start, &removed, new_text, before, editing::now(cx));
        }
        // A secret field marks no composition: what an input method composes goes in as typed text, as bullets.
        if inserted > 0 && self.secret.is_none() {
            self.marked_range = Some(range.start..range.start + inserted);
        } else {
            self.marked_range = None;
        }
        let new_text = &new_text[..inserted];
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
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.secret.is_some() {
            return None;
        }
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + last_layout.x_for_index(range.start) - self.scroll, bounds.top()),
            point(bounds.left() + last_layout.x_for_index(range.end) - self.scroll, bounds.bottom()),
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
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.secret.is_some() {
            return None;
        }
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let utf8_index = last_layout.closest_index_for_x(line_point.x + self.scroll);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll: Pixels,
}

impl gpui::Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(18.).into();
        style.min_size.width = px(0.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let palette = *Palette::get(cx);
        let input = self.input.read(cx);
        let content = input.displayed();
        let selected_range =
            input.displayed_offset(input.selected_range.start)..input.displayed_offset(input.selected_range.end);
        let cursor = input.displayed_offset(input.cursor_offset());
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), palette.text_subtle)
        } else {
            (content, if input.disabled { palette.text_disabled } else { palette.text })
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = input.marked_range.as_ref() {
            vec![
                TextRun { len: marked_range.start, ..run.clone() },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.0), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: display_text.len() - marked_range.end, ..run },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor);
        // Room for the caret itself at the end of the text.
        let width = (bounds.size.width - px(1.)).max(px(0.));
        let end = line.x_for_index(line.len());
        // (a field without the keyboard shows the start of its text)
        let scroll = if input.focus_handle.is_focused(window) {
            input.scroll.min(end - width).max(cursor_pos - width).min(cursor_pos).max(px(0.))
        } else {
            px(0.)
        };
        let left = bounds.left() - scroll;
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(point(left + cursor_pos, bounds.top()), size(px(1.), bounds.bottom() - bounds.top())),
                    palette.accent,
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(left + line.x_for_index(selected_range.start), bounds.top()),
                        point(left + line.x_for_index(selected_range.end), bounds.bottom()),
                    ),
                    palette.selection_bg,
                )),
                None,
            )
        };
        PrepaintState { line: Some(line), cursor, selection, scroll }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let line = prepaint.line.take().unwrap();
        let scroll = prepaint.scroll;
        line.paint(point(bounds.left() - scroll, bounds.top()), px(18.), gpui::TextAlign::Left, None, window, cx)
            .unwrap();
        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll = scroll;
        });
    }
}

impl Render for TextInput {
    /// The text line only (the owner draws the field's frame, icon and clear button around it).
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // C#: a TextBox focused by `Focus(NavigationMethod.Tab)` (the dialog's first focus) selects its text.
        let focused = self.focus_handle.is_focused(window);
        if focused && !self.had_focus && crate::controls::button::is_host_focus(&self.focus_handle, cx) {
            self.selected_range = 0..self.txt().len();
            self.selection_reversed = false;
        }
        self.had_focus = focused;
        // A secret field is a password field to assistive technology, with no value.
        let a11y = if self.secret.is_some() {
            A11y::new(gpui::Role::PasswordInput, self.accessible_name().clone())
        } else {
            A11y::text_input(self.accessible_name().clone(), self.content.clone())
        }
        .placeholder(self.placeholder.clone())
        .help(self.help.clone())
        .disabled(self.disabled);
        let this = cx.entity().downgrade();
        let field = div()
            .id("text-input")
            .a11y(a11y)
            .on_a11y_action(gpui::AccessibleAction::SetValue, move |data, window, cx| {
                if let Some(gpui::accesskit::ActionData::Value(value)) = data {
                    let value = value.to_string();
                    this.update(cx, |input, cx| {
                        let end = input.txt().len();
                        input.edit(Edit::Whole, 0..end, &value, window, cx);
                    })
                    .ok();
                }
            })
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .key_context(if self.secret.is_some() { SECRET_FIELD } else { FIELD })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|input, _, _, _| input.press = Press::default()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|input, _, _, _| input.press = Press::default()))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() });
        editing::edit_actions(field, cx)
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The frame of a text field (`TextBox`): 28 px high, 6 px radius, a leading icon, an accent border when focused.
pub fn field_frame(input: &Entity<TextInput>, leading: Option<&'static str>, window: &Window, cx: &App) -> gpui::Div {
    let palette = Palette::get(cx);
    let focused = input.read(cx).focus_handle.is_focused(window);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(palette.field_bg)
        .border_1()
        .border_color(if focused { palette.focus_ring } else { palette.line_strong })
        .text_size(px(13.))
        .children(leading.map(|path| crate::kit::icon(path, 14., palette.text_subtle)))
        .child(input.clone())
        .children(focused.then(crate::kit::reveal))
}

#[cfg(any(test, feature = "selfcheck"))]
mod secret_tests {
    use gpui::{ClipboardItem, Entity, Role, TestAppContext, VisualTestContext};

    use super::*;
    use crate::controls::a11y::testing::A11yTree;

    fn field(cx: &mut TestAppContext, secret: bool) -> (Entity<TextInput>, &'static mut VisualTestContext) {
        cx.update(|cx| {
            cx.set_global(Palette::light());
            bind_keys(cx);
        });
        let (input, visual) = cx.add_window_view(move |_, cx| {
            let input = TextInput::new("Password", cx).label("Password");
            if secret { input.secret() } else { input }
        });
        let visual: &'static mut VisualTestContext = Box::leak(Box::new(visual.clone()));
        let handle = input.read_with(visual, |input, _| input.focus_handle.clone());
        visual.update(|window, cx| window.focus(&handle, cx));
        (input, visual)
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_secret_field_keeps_its_text_out_of_everything_but_take_secret(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        cx.simulate_input("hunter2 \u{1f600}x");
        input.read_with(cx, |input, _| {
            assert_eq!(input.text(), "", "text() does not give a secret out");
            assert_eq!(input.take_secret().expose(), "hunter2 \u{1f600}x");
            assert_eq!(input.displayed().as_ref(), BULLET.repeat(10), "one bullet per character, the emoji one too");
            assert!(!format!("{:?}", input.take_secret()).contains("hunter"));
        });
        let tree = A11yTree::of(cx);
        let node = tree.expect(Role::PasswordInput, "Password");
        assert_eq!(node.value, None, "no value reaches assistive technology");
        let json = cx.update(|window, _| window.debug_a11y_tree_json()).unwrap();
        assert!(!json.contains("hunter"), "the secret is nowhere in the accessibility tree");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_secret_field_gives_nothing_to_text_services_or_the_clipboard(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        cx.simulate_input("abc");
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        cx.simulate_keystrokes("secondary-a secondary-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
            Some("before"),
            "Copy does nothing"
        );
        cx.simulate_keystrokes("secondary-x");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
            Some("before"),
            "Cut does nothing"
        );
        assert_eq!(
            input.read_with(cx, |input, _| input.take_secret().expose().to_string()),
            "abc",
            "Cut keeps the text"
        );
        input.update_in(cx, |input, window, cx| {
            assert_eq!(input.text_for_range(0..3, &mut None, window, cx), None);
            assert_eq!(input.bounds_for_range(0..3, Bounds::default(), window, cx), None);
            assert_eq!(input.character_index_for_point(point(px(1.), px(1.)), window, cx), None);
        });
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_pasted_secret_loses_its_line_breaks_and_a_composition_is_not_marked(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        cx.write_to_clipboard(ClipboardItem::new_string("tok en\r\n".into()));
        cx.simulate_keystrokes("secondary-v");
        input.update_in(cx, |input, window, cx| {
            assert_eq!(input.take_secret().expose(), "tok en");
            input.replace_and_mark_text_in_range(None, "xy", None, window, cx);
            assert!(input.marked_range.is_none(), "no composition text is marked, so none is painted as it is");
            assert_eq!(input.take_secret().expose(), "tok enxy");
        });
    }

    #[sgd_selfcheck_macros::view_test]
    fn the_caret_moves_by_whole_characters_and_a_click_maps_back(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        cx.simulate_input("a\u{1f468}\u{200d}\u{1f469}b");
        input.update(cx, |input, _| {
            let family = "\u{1f468}\u{200d}\u{1f469}";
            assert_eq!(input.displayed().chars().count(), 3, "a, the family sign as one, b");
            let end = input.txt().len();
            assert_eq!(editing::grapheme_left(input.txt(), end), 1 + family.len());
            assert_eq!(editing::grapheme_left(input.txt(), 1 + family.len()), 1);
            assert_eq!(input.displayed_offset(1 + family.len()), 2 * BULLET.len());
            assert_eq!(input.text_offset(2 * BULLET.len()), 1 + family.len());
        });
        cx.simulate_keystrokes("left left");
        input.read_with(cx, |input, _| assert_eq!(input.cursor_offset(), 1));
    }

    #[sgd_selfcheck_macros::view_test]
    fn clearing_a_secret_field_empties_it_and_nothing_keeps_a_history_or_word_moves(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        cx.simulate_input("one two");
        // The field binds no undo, redo, word movement or word deletion, and no double-click selection.
        for (mac, keys) in [
            (false, "ctrl-z ctrl-y ctrl-shift-z ctrl-left ctrl-right ctrl-shift-left ctrl-backspace ctrl-delete"),
            (true, "cmd-z shift-cmd-z alt-left alt-right alt-shift-left alt-backspace alt-delete"),
        ] {
            for key in keys.split(' ') {
                let typed = [gpui::Keystroke::parse(key).unwrap()];
                let bound = |field| {
                    let keys = editing::bindings(field, field == SECRET_FIELD, mac);
                    keys.iter().any(|binding| binding.match_keystrokes(&typed).is_some())
                };
                assert!(!bound(SECRET_FIELD), "{key} in a secret field");
                assert!(bound(FIELD), "{key} in another field");
            }
        }
        for key in ["ctrl-left", "ctrl-shift-left", "alt-left", "alt-shift-left"] {
            cx.simulate_keystrokes(key);
            input.read_with(cx, |input, _| assert_eq!(input.selected_range, 7..7, "{key} moved the caret"));
        }
        for key in ["ctrl-backspace", "ctrl-delete", "ctrl-z", "alt-backspace", "cmd-z"] {
            cx.simulate_keystrokes(key);
        }
        let place = input.read_with(cx, |input, _| input.last_bounds.unwrap().center());
        cx.simulate_event(MouseDownEvent { position: place, click_count: 2, ..Default::default() });
        input.read_with(cx, |input, _| {
            assert!(input.selected_range.is_empty(), "a double-click tells where a word is");
            assert!(input.history.is_empty(), "the field keeps what was typed");
        });
        assert_eq!(input.read_with(cx, |input, _| input.take_secret().expose().to_string()), "one two");
        input.update(cx, |input, cx| input.clear_secret(cx));
        input.read_with(cx, |input, _| {
            assert!(input.is_empty());
            assert_eq!(input.displayed().as_ref(), "");
        });
        cx.simulate_keystrokes("ctrl-z");
        assert!(input.read_with(cx, |input, _| input.is_empty()), "Ctrl+Z does not bring it back");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_secret_field_takes_at_most_its_capacity_without_moving_its_buffer(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, true);
        let before = input.read_with(cx, |input, _| input.secret.as_ref().unwrap().expose().as_ptr());
        cx.simulate_input(&"x".repeat(1500));
        input.read_with(cx, |input, _| {
            let secret = input.secret.as_ref().unwrap();
            assert_eq!(secret.len(), sgd_workspace::secret::SECRET_CAPACITY);
            assert_eq!(secret.expose().as_ptr(), before);
        });
    }

    #[sgd_selfcheck_macros::view_test]
    fn the_caret_of_a_text_longer_than_the_field_stays_in_sight(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, false);
        cx.simulate_input(&"a long folder name/".repeat(40));
        let caret = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            input.read_with(cx, |input, _| {
                let line = input.last_layout.as_ref().unwrap();
                let at = line.x_for_index(input.cursor_offset()) - input.scroll;
                (at, input.scroll, input.last_bounds.unwrap().size.width)
            })
        };
        let (at, scroll, width) = caret(cx);
        assert!(scroll > px(0.), "the line did not move");
        assert!(at >= px(0.) && at <= width, "the caret is at {at:?} of {width:?}");
        cx.simulate_keystrokes("home");
        let (at, scroll, _) = caret(cx);
        assert_eq!((at, scroll), (px(0.), px(0.)));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_normal_field_is_unchanged(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, false);
        cx.simulate_input("hello world");
        cx.simulate_keystrokes("secondary-a secondary-c");
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("hello world"));
        input.read_with(cx, |input, _| {
            assert_eq!(input.text(), "hello world");
            assert_eq!(input.displayed().as_ref(), "hello world");
            assert!(!input.is_secret());
        });
        let tree = A11yTree::of(cx);
        assert_eq!(tree.expect(Role::TextInput, "Password").value.as_deref(), Some("hello world"));
    }
}
