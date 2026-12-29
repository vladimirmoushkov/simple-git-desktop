//! What the text fields do alike, in one place: the editing keys of each system, where words begin and end, the
//! selection by the mouse, and the steps that Undo takes back. `text_input.rs` (one line) and `text_area.rs` (several
//! lines) hold the text and draw it.
//!
//! A secret field (`TextInput::secret`) has none of the word keys and no Undo: they would tell where its words are, and
//! keep what was typed.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{App, ClipboardItem, Context, Div, InteractiveElement as _, KeyBinding, Stateful, Window, actions};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    sg_edit,
    [
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        TextStart,
        TextEnd,
        SelectTextStart,
        SelectTextEnd,
        SelectAll,
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Cut,
        Copy,
        Paste,
        Undo,
        Redo
    ]
);

/// The keys of a field with the key context `field`. `secret`: without words and Undo.
///
/// Windows and Linux edit with Ctrl. On macOS the clipboard, Undo and the ends of a line are on Cmd and the words on
/// Option; there, as in every text field of the system, Ctrl+A is the start of the line and Ctrl+E its end.
pub fn bindings(field: &'static str, secret: bool, mac: bool) -> Vec<KeyBinding> {
    let field = Some(field);
    let mut keys = vec![
        KeyBinding::new("backspace", Backspace, field),
        KeyBinding::new("shift-backspace", Backspace, field),
        KeyBinding::new("delete", Delete, field),
        KeyBinding::new("left", Left, field),
        KeyBinding::new("right", Right, field),
        KeyBinding::new("shift-left", SelectLeft, field),
        KeyBinding::new("shift-right", SelectRight, field),
        KeyBinding::new("home", LineStart, field),
        KeyBinding::new("end", LineEnd, field),
        KeyBinding::new("shift-home", SelectLineStart, field),
        KeyBinding::new("shift-end", SelectLineEnd, field),
    ];
    if mac {
        keys.extend([
            KeyBinding::new("cmd-a", SelectAll, field),
            KeyBinding::new("cmd-v", Paste, field),
            KeyBinding::new("cmd-c", Copy, field),
            KeyBinding::new("cmd-x", Cut, field),
            KeyBinding::new("ctrl-a", LineStart, field),
            KeyBinding::new("ctrl-e", LineEnd, field),
            KeyBinding::new("cmd-left", LineStart, field),
            KeyBinding::new("cmd-right", LineEnd, field),
            KeyBinding::new("shift-cmd-left", SelectLineStart, field),
            KeyBinding::new("shift-cmd-right", SelectLineEnd, field),
            KeyBinding::new("cmd-up", TextStart, field),
            KeyBinding::new("cmd-down", TextEnd, field),
            KeyBinding::new("shift-cmd-up", SelectTextStart, field),
            KeyBinding::new("shift-cmd-down", SelectTextEnd, field),
            KeyBinding::new("cmd-backspace", DeleteToLineStart, field),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-a", SelectAll, field),
            KeyBinding::new("ctrl-v", Paste, field),
            KeyBinding::new("ctrl-c", Copy, field),
            KeyBinding::new("ctrl-x", Cut, field),
            KeyBinding::new("shift-insert", Paste, field),
            KeyBinding::new("ctrl-insert", Copy, field),
            KeyBinding::new("shift-delete", Cut, field),
            KeyBinding::new("ctrl-home", TextStart, field),
            KeyBinding::new("ctrl-end", TextEnd, field),
            KeyBinding::new("ctrl-shift-home", SelectTextStart, field),
            KeyBinding::new("ctrl-shift-end", SelectTextEnd, field),
        ]);
    }
    if secret {
        return keys;
    }
    if mac {
        keys.extend([
            KeyBinding::new("alt-left", WordLeft, field),
            KeyBinding::new("alt-right", WordRight, field),
            KeyBinding::new("alt-shift-left", SelectWordLeft, field),
            KeyBinding::new("alt-shift-right", SelectWordRight, field),
            KeyBinding::new("alt-backspace", DeleteWordLeft, field),
            KeyBinding::new("alt-delete", DeleteWordRight, field),
            KeyBinding::new("cmd-z", Undo, field),
            KeyBinding::new("shift-cmd-z", Redo, field),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-left", WordLeft, field),
            KeyBinding::new("ctrl-right", WordRight, field),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, field),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, field),
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, field),
            KeyBinding::new("ctrl-delete", DeleteWordRight, field),
            KeyBinding::new("ctrl-z", Undo, field),
            KeyBinding::new("ctrl-y", Redo, field),
            KeyBinding::new("ctrl-shift-z", Redo, field),
        ]);
    }
    keys
}

// ---------------------------------------------------------------------------------------------------------------- words

#[derive(Clone, Copy, PartialEq, Eq)]
enum Piece {
    Space,
    Word,
    /// Punctuation and signs. Several in a row are one piece.
    Signs,
}

/// The pieces of `text` in order, by the word boundaries of Unicode (UAX #29).
fn pieces(text: &str) -> impl DoubleEndedIterator<Item = (Range<usize>, Piece)> {
    let mut pieces: Vec<(Range<usize>, Piece)> = Vec::new();
    for (start, part) in text.split_word_bound_indices() {
        let kind = if part.chars().all(char::is_whitespace) {
            Piece::Space
        } else if part.chars().any(|c| c.is_alphanumeric() || c == '_') {
            Piece::Word
        } else {
            Piece::Signs
        };
        match pieces.last_mut() {
            Some((range, last)) if *last == kind && kind != Piece::Word => range.end = start + part.len(),
            _ => pieces.push((start..start + part.len(), kind)),
        }
    }
    pieces.into_iter()
}

/// The start of the word before `offset`.
pub fn word_left(text: &str, offset: usize) -> usize {
    pieces(&text[..offset]).rev().find(|(_, kind)| *kind != Piece::Space).map_or(0, |(range, _)| range.start)
}

/// The end of the word at or after `offset`.
pub fn word_right(text: &str, offset: usize) -> usize {
    let found = pieces(text).find(|(range, kind)| range.end > offset && *kind != Piece::Space);
    found.map_or(text.len(), |(range, _)| range.end)
}

/// The word (or the signs, or the space) at `offset`: what a double-click there selects. Behind the last letter of a word
/// it is that word.
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let mut found = 0..0;
    for (range, kind) in pieces(text) {
        if range.start > offset || (range.start == offset && kind == Piece::Space && offset > 0) {
            break;
        }
        found = range;
    }
    found
}

pub fn grapheme_left(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true).rev().find_map(|(index, _)| (index < offset).then_some(index)).unwrap_or(0)
}

pub fn grapheme_right(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true).find_map(|(index, _)| (index > offset).then_some(index)).unwrap_or(text.len())
}

// ----------------------------------------------------------------------------------------------------------------- Undo

/// The selection, and whether the caret is at its start.
pub type Selected = (Range<usize>, bool);

/// How an edit came about, which decides whether it goes on with the step before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Typed,
    Deleted,
    /// An input method shows what it is composing.
    Composed,
    /// Pasted, cut, or put in by an assistant: a step of its own.
    Whole,
}

struct Step {
    at: usize,
    removed: String,
    inserted: String,
    before: Selected,
    kind: Edit,
    last: Instant,
    /// Where the text begins that an input method is still composing.
    composing: Option<usize>,
}

/// What Undo or Redo puts in the text.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub selected: Selected,
}

/// The steps Undo takes back: what was typed, word by word, and each other edit.
#[derive(Default)]
pub struct History {
    steps: Vec<Step>,
    undone: Vec<Step>,
    /// The next edit may go on with the last step.
    open: bool,
}

/// Whoever types on after a longer pause begins a new step.
const PAUSE: Duration = Duration::from_secs(2);
const MOST_STEPS: usize = 1000;

impl History {
    /// The text is another one now, not an edited one.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    #[cfg(any(test, feature = "selfcheck"))]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.undone.is_empty()
    }

    /// The next edit is a new step (the caret was moved).
    pub fn close(&mut self) {
        self.open = false;
    }

    /// `removed` at `at` was replaced by `inserted`; `before`: the selection until then.
    pub fn edited(&mut self, kind: Edit, at: usize, removed: &str, inserted: &str, before: Selected, now: Instant) {
        if removed == inserted {
            return;
        }
        self.undone.clear();
        let goes_on =
            self.open && self.steps.last_mut().is_some_and(|last| last.goes_on(kind, at, removed, inserted, now));
        if !goes_on {
            self.steps.push(Step {
                at,
                removed: removed.into(),
                inserted: inserted.into(),
                before,
                kind,
                last: now,
                composing: (kind == Edit::Composed).then_some(at),
            });
            if self.steps.len() > MOST_STEPS {
                self.steps.remove(0);
            }
        }
        // (a composition that was given up has changed nothing)
        if self.steps.last().is_some_and(|last| last.removed == last.inserted) {
            self.steps.pop();
            self.open = false;
            return;
        }
        // What an input method put in as a whole (a word, a phrase) is a step; a letter with an accent goes on.
        self.open = kind != Edit::Whole && (kind != Edit::Typed || inserted.graphemes(true).count() <= 1);
    }

    pub fn undo(&mut self) -> Option<Change> {
        self.open = false;
        let step = self.steps.pop()?;
        let change = Change {
            range: step.at..step.at + step.inserted.len(),
            text: step.removed.clone(),
            selected: step.before.clone(),
        };
        self.undone.push(step);
        Some(change)
    }

    pub fn redo(&mut self) -> Option<Change> {
        self.open = false;
        let step = self.undone.pop()?;
        let end = step.at + step.inserted.len();
        let change = Change {
            range: step.at..step.at + step.removed.len(),
            text: step.inserted.clone(),
            selected: (end..end, false),
        };
        self.steps.push(step);
        Some(change)
    }
}

impl Step {
    /// Takes the edit into this step when it goes on with it.
    fn goes_on(&mut self, kind: Edit, at: usize, removed: &str, inserted: &str, now: Instant) -> bool {
        let end = self.at + self.inserted.len();
        if let Some(from) = self.composing.filter(|from| at >= *from && at + removed.len() <= end) {
            self.inserted.replace_range(at - self.at..at - self.at + removed.len(), inserted);
            self.composing = (kind == Edit::Composed).then_some(from);
            self.kind = Edit::Typed;
            self.last = now;
            return true;
        }
        if now.saturating_duration_since(self.last) > PAUSE {
            return false;
        }
        let space = |c: Option<char>| c.is_some_and(char::is_whitespace);
        let goes_on = match kind {
            Edit::Typed | Edit::Composed if self.kind == Edit::Typed => {
                let new_word = space(self.inserted.chars().next_back()) && !space(inserted.chars().next());
                let goes_on = removed.is_empty() && at == end && !new_word;
                if goes_on {
                    self.inserted.push_str(inserted);
                    self.composing = (kind == Edit::Composed).then_some(at);
                }
                goes_on
            }
            Edit::Deleted if self.kind == Edit::Deleted && self.inserted.is_empty() => {
                if at + removed.len() == self.at
                    && !(space(self.removed.chars().next()) && !space(removed.chars().last()))
                {
                    self.removed.insert_str(0, removed);
                    self.at = at;
                    true
                } else if at == self.at && !(space(self.removed.chars().last()) && !space(removed.chars().next())) {
                    self.removed.push_str(removed);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if goes_on {
            self.last = now;
        }
        goes_on
    }
}

// ---------------------------------------------------------------------------------------------------------- the fields

/// A text field: `TextInput` or `TextArea`.
pub trait EditField: Sized + 'static {
    /// The whole text. A secret field gives it to nobody else.
    fn edited_text(&self) -> &str;
    fn selected(&self) -> Selected;
    fn is_secret(&self) -> bool {
        false
    }
    /// The start or the end of the line the caret is in, as it is drawn.
    fn line_edge(&self, end: bool) -> usize;
    /// Selects a range as it is.
    fn select(&mut self, selected: Selected, window: &mut Window, cx: &mut Context<Self>);
    /// Moves the caret; `select`: and keeps the other end of the selection.
    fn put_caret(&mut self, offset: usize, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (range, reversed) = self.selected();
        let fixed = match (select, reversed) {
            (false, _) => offset,
            (true, false) => range.start,
            (true, true) => range.end,
        };
        self.select((fixed.min(offset)..fixed.max(offset), offset < fixed), window, cx);
    }
    fn press(&mut self) -> &mut Press;
    /// Replaces `range` by `text`, as one edit by the person.
    fn edit(&mut self, kind: Edit, range: Range<usize>, text: &str, window: &mut Window, cx: &mut Context<Self>);
    /// Puts pasted text in place of the selection.
    fn paste(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>);
    /// `None` when the field takes no edits now, or is a secret one.
    fn history(&mut self) -> Option<&mut History>;
    /// Puts back what Undo or Redo gives.
    fn restore(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>);
}

/// The mouse button is held in a field.
#[derive(Default)]
pub struct Press {
    held: bool,
    /// The word that a double click selected: a drag goes on by words from it.
    from: Option<Range<usize>>,
}

/// A click puts the caret, two select the word, three everything; Shift goes on from where the selection began.
pub fn pressed<F: EditField>(
    field: &mut F,
    offset: usize,
    clicks: usize,
    shift: bool,
    window: &mut Window,
    cx: &mut Context<F>,
) {
    let text = field.edited_text();
    let from = match clicks {
        _ if shift || field.is_secret() => None,
        0 | 1 => None,
        2 => Some(word_at(text, offset)),
        _ => Some(0..text.len()),
    };
    *field.press() = Press { held: true, from: from.clone() };
    match from {
        Some(range) => field.select((range, false), window, cx),
        None => field.put_caret(offset, shift, window, cx),
    }
}

pub fn dragged<F: EditField>(field: &mut F, offset: usize, window: &mut Window, cx: &mut Context<F>) {
    if !field.press().held {
        return;
    }
    match field.press().from.clone() {
        None => field.put_caret(offset, true, window, cx),
        Some(from) => {
            let word = word_at(field.edited_text(), offset);
            let back = offset < from.start;
            let range = if back { word.start..from.end } else { from.start..from.end.max(word.end) };
            field.select((range, back), window, cx);
        }
    }
}

fn caret(field: &impl EditField) -> usize {
    let (range, reversed) = field.selected();
    if reversed { range.start } else { range.end }
}

/// Left or Right without Shift: a selection collapses to that side.
fn step<F: EditField>(field: &mut F, right: bool, window: &mut Window, cx: &mut Context<F>) {
    let (range, _) = field.selected();
    let target = match (range.is_empty(), right) {
        (true, false) => grapheme_left(field.edited_text(), range.start),
        (true, true) => grapheme_right(field.edited_text(), range.end),
        (false, false) => range.start,
        (false, true) => range.end,
    };
    field.put_caret(target, false, window, cx);
}

/// Removes the selection, or without one what lies between the caret and `target`.
fn remove<F: EditField>(
    field: &mut F,
    target: impl Fn(&str, usize) -> usize,
    window: &mut Window,
    cx: &mut Context<F>,
) {
    let (mut range, _) = field.selected();
    let mut kind = Edit::Whole;
    if range.is_empty() {
        let (from, to) = (range.start, target(field.edited_text(), range.start));
        range = from.min(to)..from.max(to);
        kind = Edit::Deleted;
    }
    if !range.is_empty() {
        field.edit(kind, range, "", window, cx);
    }
}

fn copy<F: EditField>(field: &mut F, cut: bool, window: &mut Window, cx: &mut Context<F>) {
    let (range, _) = field.selected();
    // The clipboard is shared with every program: a secret does not go there.
    if range.is_empty() || field.is_secret() {
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(field.edited_text()[range.clone()].to_string()));
    if cut {
        field.edit(Edit::Whole, range, "", window, cx);
    }
}

fn travel<F: EditField>(field: &mut F, redo: bool, window: &mut Window, cx: &mut Context<F>) {
    let change = field.history().and_then(|history| if redo { history.redo() } else { history.undo() });
    if let Some(change) = change {
        field.restore(change, window, cx);
    }
}

/// Gives the element of a field what its keys do.
pub fn edit_actions<F: EditField>(element: Stateful<Div>, cx: &mut Context<F>) -> Stateful<Div> {
    macro_rules! to {
        ($element:expr, $($action:ident, $select:literal, |$field:ident| $target:expr;)*) => {
            $element$(.on_action(cx.listener(|$field: &mut F, _: &$action, window, cx| {
                let target = $target;
                $field.put_caret(target, $select, window, cx);
            })))*
        };
    }
    let element = to!(element,
        SelectLeft, true, |field| grapheme_left(field.edited_text(), caret(field));
        SelectRight, true, |field| grapheme_right(field.edited_text(), caret(field));
        WordLeft, false, |field| word_left(field.edited_text(), caret(field));
        WordRight, false, |field| word_right(field.edited_text(), caret(field));
        SelectWordLeft, true, |field| word_left(field.edited_text(), caret(field));
        SelectWordRight, true, |field| word_right(field.edited_text(), caret(field));
        LineStart, false, |field| field.line_edge(false);
        LineEnd, false, |field| field.line_edge(true);
        SelectLineStart, true, |field| field.line_edge(false);
        SelectLineEnd, true, |field| field.line_edge(true);
        TextStart, false, |_field| 0;
        TextEnd, false, |field| field.edited_text().len();
        SelectTextStart, true, |_field| 0;
        SelectTextEnd, true, |field| field.edited_text().len();
    );
    element
        .on_action(cx.listener(|field: &mut F, _: &Left, window, cx| step(field, false, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &Right, window, cx| step(field, true, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &SelectAll, window, cx| {
            field.put_caret(0, false, window, cx);
            field.put_caret(field.edited_text().len(), true, window, cx);
        }))
        .on_action(cx.listener(|field: &mut F, _: &Backspace, window, cx| remove(field, grapheme_left, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &Delete, window, cx| remove(field, grapheme_right, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &DeleteWordLeft, window, cx| remove(field, word_left, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &DeleteWordRight, window, cx| remove(field, word_right, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &DeleteToLineStart, window, cx| {
            let start = field.line_edge(false);
            // (at the start of a line the line break before it goes)
            remove(field, |text, offset| if start < offset { start } else { grapheme_left(text, offset) }, window, cx)
        }))
        .on_action(cx.listener(|field: &mut F, _: &Cut, window, cx| copy(field, true, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &Copy, window, cx| copy(field, false, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &Paste, window, cx| {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                field.paste(text, window, cx);
            }
        }))
        .on_action(cx.listener(|field: &mut F, _: &Undo, window, cx| travel(field, false, window, cx)))
        .on_action(cx.listener(|field: &mut F, _: &Redo, window, cx| travel(field, true, window, cx)))
}

/// The time an edit is made at (a test sets it).
pub fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

#[cfg(test)]
mod tests {
    use gpui::{
        Entity, Keystroke, MouseDownEvent, MouseMoveEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    };

    use super::*;
    use crate::controls::TextArea;
    use crate::controls::text_area::AreaHeight;
    use crate::palette::Palette;
    use crate::text_input::TextInput;

    fn bound(mac: bool, typed: &'static str) -> &'static str {
        let typed = [Keystroke::parse(typed).unwrap()];
        bindings("Field", false, mac)
            .iter()
            .find(|binding| binding.match_keystrokes(&typed) == Some(false))
            .map_or("", |binding| binding.action().name())
            .trim_start_matches("sg_edit::")
    }

    #[test]
    fn each_system_has_its_own_editing_keys() {
        // (the key, Windows and Linux, macOS)
        for (key, other, mac) in [
            ("ctrl-a", "SelectAll", "LineStart"),
            ("ctrl-e", "", "LineEnd"),
            ("cmd-a", "", "SelectAll"),
            ("ctrl-v", "Paste", ""),
            ("cmd-v", "", "Paste"),
            ("shift-insert", "Paste", ""),
            ("ctrl-insert", "Copy", ""),
            ("shift-delete", "Cut", ""),
            ("ctrl-z", "Undo", ""),
            ("cmd-z", "", "Undo"),
            ("ctrl-y", "Redo", ""),
            ("ctrl-shift-z", "Redo", ""),
            ("shift-cmd-z", "", "Redo"),
            ("ctrl-left", "WordLeft", ""),
            ("alt-left", "", "WordLeft"),
            ("ctrl-shift-right", "SelectWordRight", ""),
            ("alt-shift-right", "", "SelectWordRight"),
            ("ctrl-backspace", "DeleteWordLeft", ""),
            ("alt-backspace", "", "DeleteWordLeft"),
            ("cmd-backspace", "", "DeleteToLineStart"),
            ("ctrl-delete", "DeleteWordRight", ""),
            ("alt-delete", "", "DeleteWordRight"),
            ("home", "LineStart", "LineStart"),
            ("shift-end", "SelectLineEnd", "SelectLineEnd"),
            ("cmd-right", "", "LineEnd"),
            ("shift-cmd-left", "", "SelectLineStart"),
            ("ctrl-home", "TextStart", ""),
            ("ctrl-shift-end", "SelectTextEnd", ""),
            ("cmd-down", "", "TextEnd"),
            ("shift-cmd-up", "", "SelectTextStart"),
        ] {
            assert_eq!((bound(false, key), bound(true, key)), (other, mac), "{key}");
        }
    }

    #[test]
    fn words_are_those_of_unicode() {
        // `|` stands wherever a step to the right by words stops, and then to the left.
        for (text, right, left) in [
            ("one two  three", "one| two|  three|", "|one |two  |three"),
            ("na\u{ef}ve caf\u{e9}s", "na\u{ef}ve| caf\u{e9}s|", "|na\u{ef}ve |caf\u{e9}s"),
            (
                "\u{43c}\u{438}\u{440} \u{434}\u{430}",
                "\u{43c}\u{438}\u{440}| \u{434}\u{430}|",
                "|\u{43c}\u{438}\u{440} |\u{434}\u{430}",
            ),
            ("don't stop", "don't| stop|", "|don't |stop"),
            ("a_b::c...", "a_b|::|c|...|", "|a_b|::|c|..."),
            ("one\n\ntwo", "one|\n\ntwo|", "|one\n\n|two"),
            (" end ", " end| |", " |end "),
            ("", "", ""),
        ] {
            let marked = |mut offset: usize, next: &dyn Fn(usize) -> usize| {
                let mut stops = Vec::new();
                while next(offset) != offset {
                    offset = next(offset);
                    stops.push(offset);
                }
                stops.sort();
                let mut marked = text.to_string();
                stops.iter().rev().for_each(|stop| marked.insert(*stop, '|'));
                marked
            };
            assert_eq!(marked(0, &|offset| word_right(text, offset)), right, "right in {text:?}");
            let to_the_left = marked(text.len(), &|offset| word_left(text, offset));
            // (a space at the start is stepped over, to the start of the text)
            assert_eq!(
                to_the_left.strip_prefix('|').filter(|_| text.starts_with(' ')).unwrap_or(&to_the_left),
                left,
                "left in {text:?}"
            );
        }
    }

    #[test]
    fn a_double_click_takes_the_word_under_it() {
        let text = "one  two, caf\u{e9}\nlast";
        for (offset, word) in [
            (0, "one"),
            (2, "one"),
            (3, "one"),
            (4, "  "),
            (5, "two"),
            (8, "two"),
            (10, "caf\u{e9}"),
            (15, "caf\u{e9}"),
            (16, "last"),
            (20, "last"),
        ] {
            let found = word_at(text, offset);
            let found = &text[found];
            assert!(found == word || (offset == 8 && found == ","), "at {offset}: {found:?}");
        }
    }

    /// Plays edits into a history and a text, and gives the texts Undo goes back through.
    struct Played {
        text: String,
        history: History,
        now: Instant,
    }

    impl Played {
        fn new() -> Self {
            Self { text: String::new(), history: History::default(), now: Instant::now() }
        }

        fn edit(&mut self, kind: Edit, range: Range<usize>, inserted: &str) {
            let removed = self.text[range.clone()].to_string();
            let caret = self.text.len();
            self.history.edited(kind, range.start, &removed, inserted, (caret..caret, false), self.now);
            self.text.replace_range(range, inserted);
        }

        fn keys(&mut self, typed: &str) {
            for letter in typed.graphemes(true) {
                self.edit(Edit::Typed, self.text.len()..self.text.len(), letter);
            }
        }

        fn back(&mut self, count: usize) {
            for _ in 0..count {
                self.edit(Edit::Deleted, grapheme_left(&self.text, self.text.len())..self.text.len(), "");
            }
        }

        fn undone(&mut self) -> Vec<String> {
            let written = self.text.clone();
            let mut texts = Vec::new();
            while let Some(change) = self.history.undo() {
                self.text.replace_range(change.range, &change.text);
                texts.push(self.text.clone());
            }
            while let Some(change) = self.history.redo() {
                self.text.replace_range(change.range, &change.text);
            }
            assert_eq!(self.text, written, "Redo to the end gives what was written");
            texts
        }
    }

    #[test]
    fn undo_goes_back_by_words_and_pauses_and_other_edits_are_steps_of_their_own() {
        let mut played = Played::new();
        played.keys("fix the bug");
        assert_eq!(played.undone(), ["fix the ", "fix ", ""], "by words");

        let mut played = Played::new();
        played.keys("fix");
        played.now += Duration::from_secs(1);
        played.keys("es");
        played.now += Duration::from_secs(5);
        played.keys("t");
        assert_eq!(played.undone(), ["fixes", ""], "a short pause goes on, a long one does not");

        let mut played = Played::new();
        played.keys("fix the bug");
        played.back(5);
        assert_eq!(played.undone(), ["fix the", "fix the bug", "fix the ", "fix ", ""], "deleting, by words too");

        let mut played = Played::new();
        played.keys("ab");
        played.edit(Edit::Whole, 2..2, " pasted text ");
        played.keys("c");
        played.edit(Edit::Whole, 0..14, "");
        assert_eq!(played.undone(), ["ab pasted text c", "ab pasted text ", "ab", ""], "pasted, cut");

        let mut played = Played::new();
        played.keys("ab");
        played.history.close();
        played.keys("cd");
        assert_eq!(played.undone(), ["ab", ""], "the caret was moved");

        let mut played = Played::new();
        played.keys("one");
        played.history.undo();
        played.text.clear();
        played.keys("two");
        assert!(played.history.redo().is_none(), "what was undone is gone once something else is typed");
    }

    #[test]
    fn what_an_input_method_composes_is_one_step() {
        let mut played = Played::new();
        played.keys("ok ");
        played.edit(Edit::Composed, 3..3, "n");
        played.edit(Edit::Composed, 3..4, "ni");
        played.edit(Edit::Composed, 3..5, "nih");
        played.edit(Edit::Typed, 3..6, "\u{4f60}\u{597d}");
        played.edit(Edit::Composed, 9..9, "m");
        played.edit(Edit::Typed, 9..10, "\u{5417}");
        assert_eq!(played.undone(), ["ok \u{4f60}\u{597d}", "ok ", ""]);

        // A dead key, then its letter: the word goes on.
        let mut played = Played::new();
        played.keys("caf");
        played.edit(Edit::Composed, 3..3, "\u{b4}");
        played.edit(Edit::Typed, 3..5, "\u{e9}");
        played.keys("s");
        assert_eq!(played.undone(), [""]);

        // Given up: nothing to take back.
        let mut played = Played::new();
        played.edit(Edit::Composed, 0..0, "n");
        played.edit(Edit::Composed, 0..1, "");
        assert!(played.history.is_empty());
    }

    /// Both fields, one after the other, with the same keys.
    enum Field {
        Line(Entity<TextInput>),
        Area(Entity<TextArea>),
    }

    impl Field {
        fn text(&self, cx: &mut VisualTestContext) -> String {
            match self {
                Field::Line(field) => field.read_with(cx, |field, _| field.text().to_string()),
                Field::Area(field) => field.read_with(cx, |field, _| field.text().to_string()),
            }
        }

        fn chosen(&self, cx: &mut VisualTestContext) -> String {
            let (text, (range, _)) = match self {
                Field::Line(field) => field.read_with(cx, |field, _| (field.text().to_string(), field.selected())),
                Field::Area(field) => field.read_with(cx, |field, _| (field.text().to_string(), field.selected())),
            };
            text[range].to_string()
        }

        fn sync(&self, text: &str, cx: &mut VisualTestContext) {
            match self {
                Field::Line(field) => field.update(cx, |field, cx| field.sync_text(text, cx)),
                Field::Area(field) => field.update(cx, |field, cx| field.sync_text(text, cx)),
            }
        }
    }

    fn in_both(cx: &mut TestAppContext, steps: impl Fn(&Field, &mut VisualTestContext)) {
        cx.update(|cx| {
            cx.set_global(Palette::light());
            crate::text_input::bind_keys(cx);
            crate::controls::text_area::bind_keys(cx);
        });
        let (line, window) = cx.add_window_view(|_, cx| TextInput::new("Name", cx));
        line.update_in(window, |field, window, cx| window.focus(field.focus_handle_ref(), cx));
        window.run_until_parked();
        steps(&Field::Line(line), window);
        let (area, window) =
            cx.add_window_view(|_, cx| TextArea::new("Message", "", cx).height(AreaHeight::Between(64., 132.)));
        area.update_in(window, |area, window, cx| window.focus(&gpui::Focusable::focus_handle(area, cx), cx));
        window.run_until_parked();
        steps(&Field::Area(area), window);
    }

    /// Where a letter of the first line is, by the width of the text before it.
    fn letter(offset: f32) -> Point<Pixels> {
        point(px(3. + offset * 7.), px(12.))
    }

    #[gpui::test]
    fn undo_and_the_word_keys_work_in_every_field(cx: &mut TestAppContext) {
        let mac = cfg!(target_os = "macos");
        let key = move |mac_key: &'static str, other: &'static str| if mac { mac_key } else { other };
        in_both(cx, |field, cx| {
            cx.simulate_input("fix the bug");
            assert_eq!(field.text(cx), "fix the bug");
            cx.simulate_keystrokes("secondary-a delete");
            assert_eq!(field.text(cx), "");
            cx.simulate_keystrokes("secondary-z");
            assert_eq!(field.text(cx), "fix the bug", "everything selected and deleted is not lost");
            assert_eq!(field.chosen(cx), "fix the bug", "with the selection of then");
            cx.simulate_keystrokes("secondary-z");
            assert_eq!(field.text(cx), "fix the ");
            cx.simulate_keystrokes(key("shift-cmd-z", "ctrl-y"));
            assert_eq!(field.text(cx), "fix the bug");
            cx.simulate_keystrokes(key("alt-backspace", "ctrl-backspace"));
            assert_eq!(field.text(cx), "fix the ");
            cx.simulate_keystrokes(key("alt-left", "ctrl-left"));
            cx.simulate_input("all ");
            assert_eq!(field.text(cx), "fix all the ");
            cx.simulate_keystrokes("shift-home");
            assert_eq!(field.chosen(cx), "fix all ");
            cx.simulate_keystrokes(key("alt-delete", "ctrl-delete"));
            assert_eq!(field.text(cx), "the ", "a selection goes before a word");

            // What the app puts in is no edit of the person.
            field.sync("another", cx);
            cx.simulate_keystrokes("secondary-z");
            assert_eq!(field.text(cx), "another");
        });
    }

    #[gpui::test]
    fn a_double_click_selects_the_word_and_a_drag_goes_on_by_words(cx: &mut TestAppContext) {
        in_both(cx, |field, cx| {
            field.sync("wwwwwwww iiii wwwwwwww", cx);
            cx.run_until_parked();
            let down = |cx: &mut VisualTestContext, at: Point<Pixels>, click_count: usize| {
                cx.simulate_event(MouseDownEvent { position: at, click_count, ..Default::default() });
            };
            down(cx, letter(1.), 2);
            assert_eq!(field.chosen(cx), "wwwwwwww");
            cx.simulate_event(MouseMoveEvent {
                position: point(px(900.), px(12.)),
                pressed_button: Some(gpui::MouseButton::Left),
                ..Default::default()
            });
            assert_eq!(field.chosen(cx), "wwwwwwww iiii wwwwwwww");
            cx.simulate_mouse_up(point(px(900.), px(12.)), gpui::MouseButton::Left, Default::default());
            down(cx, letter(1.), 1);
            assert_eq!(field.chosen(cx), "");
            down(cx, letter(1.), 3);
            assert_eq!(field.chosen(cx), "wwwwwwww iiii wwwwwwww");
        });
    }
}
