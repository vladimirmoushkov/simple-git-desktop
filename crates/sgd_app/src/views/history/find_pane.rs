//! The page "Find in files", which covers the History tab: the field with its three choices, the folder, what was found
//! as files with their lines, and what was left out. New in the Rust edition; no C# view. It reads the `FindWorkflow`
//! and owns the two text boxes, the row menu and the list's scroll position; `HistoryTab` holds it and hands the keys
//! on. The design is `docs/DESIGN.md`, "Find in files".

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable as _, FontWeight, HighlightStyle, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, Stateful, Styled,
    StyledText, Subscription, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use sgd_core::GrepLine;
use sgd_workspace::workflow::{FindEvent, FindRow, FindWorkflow, HistoryActions};

use super::state;
use crate::assets::MONO_FONT;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::editing::EditField as _;
use crate::controls::menu::{MenuChoice, MenuItemSpec};
use crate::controls::{CheckBox, CommandMenu, focus_stop};
use crate::kit::{self, hline, ic, icon, icon_button, path_text, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};
use crate::views::rows::{Step, current_row_marks, keyboard_in, selection_bar};
use crate::views::{redraw_on, splitter};

/// The height of a row of the list: a file or one of its lines.
const ROW: f32 = 24.;
/// What a row takes beside the text of its line, and the width of a character of it at its size.
const BESIDE_TEXT: f32 = 78.;
const CHARACTER: f32 = 7.2;
/// The columns before the first match at most, where a line is cut at its start.
const BEFORE_MATCH: usize = 24;

/// The three choices beside the field: the sign, the name, the probe.
const TOGGLES: [(&str, &str, &str); 3] = [
    ("Aa", "Match case", "find:match-case"),
    ("ab", "Whole words", "find:whole-words"),
    (".*", "Regular expression", "find:regex"),
];

pub struct FindPane {
    find: Entity<FindWorkflow>,
    /// Copy and Open in editor; given by the window.
    actions: Option<Entity<HistoryActions>>,
    text: Entity<TextInput>,
    folder: Entity<TextInput>,
    menu: Entity<CommandMenu>,
    scroll: UniformListScrollHandle,
    /// The window's focus handle of the lists (the sidebar column's).
    focus: FocusHandle,
    /// Back, Match case, Whole words, Regular expression, With new files.
    stops: [FocusHandle; 5],
    _subscriptions: Vec<Subscription>,
}

impl FindPane {
    pub fn new(find: Entity<FindWorkflow>, focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| TextInput::new("Search in files", cx).label("Search in files").tab_stop(true));
        let folder =
            cx.new(|cx| TextInput::new("In folder (optional)", cx).label("In folder (optional)").tab_stop(true));
        let menu = cx.new(|cx| CommandMenu::new("Line actions", cx));
        let state = find.read(cx).state().clone();
        let mut subscriptions = vec![
            redraw_on(&find, cx),
            redraw_on(&state, cx),
            cx.subscribe(&text, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.find.update(cx, |find, cx| find.set_text(&text, cx));
                }
                TextInputEvent::Confirm => this.find.update(cx, |find, cx| find.search(cx)),
                TextInputEvent::Cancel => this.find.update(cx, |find, cx| find.close(cx)),
            }),
            cx.subscribe(&folder, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.find.update(cx, |find, cx| find.set_folder(&text, cx));
                }
                TextInputEvent::Confirm => this.find.update(cx, |find, cx| find.search(cx)),
                TextInputEvent::Cancel => this.find.update(cx, |find, cx| find.close(cx)),
            }),
            // The boxes follow the workflow when it forgets the question (another checkout).
            cx.observe(&find, |this, find, cx| {
                let question = find.read(cx).question().clone();
                this.text.update(cx, |input, cx| {
                    if one_line_of(input.text()) != question.text {
                        input.sync_text(&question.text, cx);
                    }
                });
                this.folder.update(cx, |input, cx| {
                    if one_line_of(input.text()) != question.folder {
                        input.sync_text(&question.folder, cx);
                    }
                });
            }),
        ];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        // (how much of a line is in sight says where it is cut)
        if let Some(width) = splitter::model(cx) {
            subscriptions.push(redraw_on(&width, cx));
        }
        FindPane {
            find,
            actions: None,
            text,
            folder,
            menu,
            scroll: UniformListScrollHandle::new(),
            focus,
            stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            _subscriptions: subscriptions,
        }
    }

    /// The window's part, done once: the actions of a row, and the keyboard when the command is used.
    pub fn connect(&mut self, actions: Entity<HistoryActions>, window: &mut Window, cx: &mut Context<Self>) {
        self.actions = Some(actions);
        let find = self.find.clone();
        self._subscriptions.push(cx.subscribe_in(&find, window, |this, find, event: &FindEvent, window, cx| {
            match event {
                FindEvent::Asked => {
                    let question = find.read(cx).question().clone();
                    this.text.update(cx, |input, cx| {
                        input.sync_text(&question.text, cx);
                        input.select((0..question.text.len(), false), window, cx);
                    });
                    this.folder.update(cx, |input, cx| input.sync_text(&question.folder, cx));
                    let handle = this.text.read(cx).focus_handle(cx);
                    // (after the page is drawn: its field has no place before)
                    cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
                }
                // Another answer begins at the top; one that is still coming in leaves the list where it is.
                FindEvent::RowsChanged if find.read(cx).rows().is_empty() => {
                    this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                }
                FindEvent::FoundAgain => {
                    if let Some(index) = find.read(cx).selected_index() {
                        this.scroll.scroll_to_item(index, gpui::ScrollStrategy::Center);
                    }
                }
                _ => {}
            }
        }));
    }

    /// Tab reaches the list after this.
    pub fn list_anchor(&self, cx: &App) -> FocusHandle {
        match self.find.read(cx).commit() {
            Some(_) => self.folder.read(cx).focus_handle(cx),
            None => self.stops[4].clone(),
        }
    }

    /// One of the two boxes has the keyboard: Down goes from there into the list.
    pub fn field_focused(&self, window: &Window, cx: &App) -> bool {
        [&self.text, &self.folder].iter().any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Down from a box: the list takes the keyboard with its first row, or the row it had. False with nothing found.
    pub fn enter_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.find.read(cx).rows().is_empty() {
            return false;
        }
        window.focus(&self.focus, cx);
        if self.find.read(cx).selected().is_none() {
            self.move_selection(Step::First, cx);
        }
        true
    }

    /// The arrows, Home, End and the page keys.
    pub fn move_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        let find = self.find.read(cx);
        let Some(next) = step.from(find.selected_index(), find.rows().len(), &self.scroll) else { return };
        self.find.update(cx, |find, cx| find.select_at(next, cx));
        self.scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    /// The list's keys: Enter shows or folds, Left and Right fold, Esc, Backspace and Alt+Left leave the page. In a box,
    /// in a menu and on a button the keys are theirs.
    pub fn handle_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        let (key, modifiers) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let none = !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform;
        if self.menu.read(cx).is_open() || self.field_focused(window, cx) {
            return false;
        }
        let back = match key {
            "escape" | "backspace" => none,
            "left" => modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift,
            _ => false,
        };
        if back {
            self.find.update(cx, |find, cx| find.close(cx));
            return true;
        }
        if !self.focus.is_focused(window) || !none {
            return false;
        }
        match key {
            "enter" => self.find.update(cx, |find, cx| find.activate(cx)),
            "left" | "right" => {
                self.find.update(cx, |find, cx| find.fold(key == "left", cx));
                if let Some(index) = self.find.read(cx).selected_index() {
                    self.scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
                }
            }
            _ => return false,
        }
        true
    }

    /// The menu key and Shift+F10: the menu of the selected row.
    pub fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.find.read(cx).selected_index() else { return false };
        let Some(bounds) = crate::views::probe::UiBounds::of(cx).get(&format!("find-row:{index}")) else {
            return false;
        };
        let at = gpui::point(bounds.left() + px(48.), bounds.center().y);
        self.show_menu(at, window, cx);
        true
    }

    fn show_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(actions), Some(row)) = (self.actions.clone(), self.find.read(cx).selected()) else { return };
        let find = self.find.read(cx);
        let (file, line) = match row {
            FindRow::File(file) => (file, None),
            FindRow::Line(file, line) => (file, Some(line)),
        };
        let Some(found) = find.files().get(file) else { return };
        // (a commit has no files on the disk, and a name that is not text cannot be handed on)
        let on_disk = find.commit().is_none() && found.path_is_text;
        let full = on_disk.then(|| find.full_path(&found.path)).flatten();
        let path = found.path.clone();
        // (of a very long line only a part was kept)
        let text = line.and_then(|line| found.lines.get(line)).map(|line| {
            let whole = !line.starts_later && !line.ends_earlier;
            (line.text.trim_end_matches(['\r', '\n']).to_string(), whole)
        });
        let mut choices = Vec::new();
        {
            let (of_disk, path, for_history) = (find.commit().is_none(), path.clone(), actions.clone());
            let blocked = actions.read(cx).found_history_blocked(&path, of_disk, cx);
            let tooltip = blocked.unwrap_or("List the commits that changed this file, also under its earlier names");
            let label = "History of this file";
            choices.push(item("find:history", label, tooltip, blocked.is_none(), move |_, cx| {
                for_history.update(cx, |actions, cx| actions.show_found_history(&path, of_disk, None, cx));
            }));
            // (its lines have the history that the file has)
            let blocked = blocked.or(found.lines.is_empty().then_some("A binary file has no lines"));
            let tooltip = blocked.unwrap_or("Show who last changed each line of the file");
            let for_blame = self.find.clone();
            choices.push(item("find:blame", "Blame", tooltip, blocked.is_none(), move |_, cx| {
                for_blame.update(cx, |find, cx| find.blame(cx));
            }));
            choices.push(MenuChoice::Separator);
        }
        if full.is_some() {
            let (actions, path) = (actions.clone(), path.clone());
            choices.push(item("find:open", "Open in editor", "Open in editor", true, move |_, cx| {
                actions.update(cx, |actions, cx| actions.open_found(&path, cx));
            }));
        }
        let copied = full.unwrap_or_else(|| path.clone());
        let can_copy_path = found.path_is_text;
        let for_path = actions.clone();
        choices.push(item("find:copy-path", "Copy path", "Copy path", can_copy_path, move |_, cx| {
            for_path.update(cx, |actions, cx| actions.copy_found("Copy path", &copied, cx));
        }));
        if let Some((text, whole)) = text {
            let actions = actions.clone();
            let tooltip = if whole { "Copy line" } else { "This line is too long to be copied from here" };
            choices.push(item("find:copy-line", "Copy line", tooltip, whole, move |_, cx| {
                actions.update(cx, |actions, cx| actions.copy_found("Copy line", &text, cx));
            }));
        }
        self.menu.update(cx, |menu, cx| menu.open_custom(at, gpui::Anchor::TopLeft, &choices, window, cx));
    }

    fn press_row(&mut self, row: FindRow, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.find.update(cx, |find, cx| {
            find.select(row, cx);
            find.activate(cx);
        });
    }

    fn row(&self, index: usize, framed: bool, palette: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let find = self.find.read(cx);
        let count = find.rows().len();
        let row = *find.rows().get(index)?;
        let selected = find.selected() == Some(row);
        let palette = *palette;
        let hover = palette.row_hover;
        let mut whole_path = None;
        let (name, expanded, content) = match row {
            FindRow::File(file) => {
                let file = find.files().get(file)?;
                let (folder, name) = match file.path.rfind('/') {
                    Some(at) => (file.path[..at].to_string(), file.path[at + 1..].to_string()),
                    None => (String::new(), file.path.clone()),
                };
                let count = if file.binary {
                    "binary".to_string()
                } else if file.cut {
                    format!("first {}", file.lines.len())
                } else {
                    file.lines.len().to_string()
                };
                let said = match (file.binary, file.lines.len()) {
                    (true, _) => format!("{}, a binary file that matches", file.path),
                    (false, 1) => format!("{}, 1 line", file.path),
                    (false, lines) => format!("{}, {lines} lines", file.path),
                };
                whole_path = Some(SharedString::from(file.path.clone()));
                let chevron = if file.folded { ic::CHEVRON_RIGHT } else { ic::CHEVRON_DOWN };
                // (a binary file has no lines to show or to hide)
                let foldable = !file.lines.is_empty();
                let content = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(icon(chevron, 12., palette.text_subtle).when(!foldable, |d| d.invisible()))
                    .child(path_text(name, folder, palette.text, palette.text_muted))
                    .child(div().flex_none().text_size(px(11.)).text_color(palette.text_muted).child(count));
                (said, foldable.then_some(!file.folded), content)
            }
            FindRow::Line(file, line) => {
                let line = find.files().get(file)?.lines.get(line)?;
                let columns = (f32::from(splitter::sidebar_width(cx)) - BESIDE_TEXT) / CHARACTER;
                let (text, marks) = shown_text(line, columns as usize);
                let said = format!("Line {}: {text}", line.number);
                // (the colour of a match in the file beside: it is seen on the chosen row, too)
                let mark = HighlightStyle {
                    background_color: Some(palette.warning_soft),
                    font_weight: Some(FontWeight::BOLD),
                    ..HighlightStyle::default()
                };
                let highlights: Vec<(Range<usize>, HighlightStyle)> =
                    marks.into_iter().map(|range| (range, mark)).collect();
                let content = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .font_family(MONO_FONT)
                    .child(
                        div()
                            .flex_none()
                            .w(px(40.))
                            .flex()
                            .justify_end()
                            .text_size(px(11.))
                            .text_color(palette.text_subtle)
                            .child(line.number.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .child(StyledText::new(SharedString::from(text)).with_highlights(highlights)),
                    );
                (said, None, content)
            }
        };
        let mut spec = A11y::option(name, index, count, selected);
        if let Some(expanded) = expanded {
            spec = spec.expanded(expanded);
        }
        Some(
            div()
                .id(("find-row", index))
                .a11y(spec)
                .when(selected, |d| d.aria_active_descendant())
                .w_full()
                .h(px(ROW))
                .px(px(4.))
                .cursor_pointer()
                .when_some(whole_path, |d, path| d.tooltip(tip(path)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| this.press_row(row, window, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.find.update(cx, |find, cx| find.select(row, cx));
                        this.show_menu(event.position, window, cx);
                        window.prevent_default();
                    }),
                )
                .child(kit::probe(format!("find-row:{index}")))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(4.))
                        .pl(px(8.))
                        .pr(px(6.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .when(selected, |d| d.bg(palette.row_selected))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .when(selected, |d| d.child(selection_bar(&palette)))
                        .when(selected, |d| d.children(current_row_marks(framed, &palette)))
                        .child(content),
                ),
        )
    }

    fn title_row(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> Div {
        let workflow = self.find.clone();
        let back = icon_button(
            "find-back",
            ic::CHEVRON_LEFT,
            14.,
            24.,
            palette.text_muted,
            palette.row_hover,
            palette.text,
            4.,
        )
        .relative()
        .child(kit::probe("find:back"))
        .a11y(A11y::button("Back to History"))
        .tooltip(tip("Back to History"))
        .on_click({
            let workflow = workflow.clone();
            move |_, _, cx| workflow.update(cx, |find, cx| find.close(cx))
        });
        let press = move |_: &mut Window, cx: &mut App| workflow.update(cx, |find, cx| find.close(cx));
        div()
            .flex_none()
            .h(px(36.))
            .ml(px(6.))
            .mr(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(focus_stop(back, &self.stops[0], true, press, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::controls::a11y::text("find-title", "Find in files")),
            )
    }

    /// The three choices inside the field.
    fn toggles(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let question = self.find.read(cx).question().clone();
        let chosen = [question.match_case, question.whole_words, question.regex];
        TOGGLES
            .into_iter()
            .enumerate()
            .map(|(at, (sign, name, probe))| {
                let on = chosen[at];
                let workflow = self.find.clone();
                let flip = Rc::new(move |cx: &mut App| {
                    workflow.update(cx, |find, cx| match at {
                        0 => find.set_match_case(!on, cx),
                        1 => find.set_whole_words(!on, cx),
                        _ => find.set_regex(!on, cx),
                    })
                });
                let click = flip.clone();
                let button = div()
                    .id(probe)
                    .a11y(A11y::button(name).toggled(on))
                    .relative()
                    .flex_none()
                    .w(px(24.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .font_family(MONO_FONT)
                    .text_color(if on { palette.accent } else { palette.text_muted })
                    .when(on, |d| d.bg(palette.accent_soft))
                    .when(!on, |d| d.hover(|s| s.bg(palette.row_hover)))
                    // (whole words: the letters stand on a line)
                    .when(at == 1, |d| d.underline())
                    .child(kit::probe(probe))
                    .tooltip(tip(name))
                    .on_click(move |_, _, cx| click(cx))
                    .child(sign);
                let press = move |_: &mut Window, cx: &mut App| flip(cx);
                focus_stop(button, &self.stops[1 + at], true, press, window, cx).into_any_element()
            })
            .collect()
    }
}

/// An item of a row's menu.
fn item(
    id: &'static str,
    label: &'static str,
    tooltip: &'static str,
    enabled: bool,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> MenuChoice {
    MenuChoice::Item(MenuItemSpec {
        id: id.into(),
        label: label.into(),
        detail: None,
        gesture: None,
        tooltip: tooltip.into(),
        enabled,
        checked: None,
        run: Rc::new(run),
    })
}

/// The text of a field as the workflow keeps it: one line.
fn one_line_of(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// The columns a character takes in a row.
fn columns_of(character: char) -> usize {
    match character {
        '\t' => 4,
        character => sgd_model::display_columns(character.encode_utf8(&mut [0; 4])) as usize,
    }
}

/// A found line as its row shows it: without the space it starts with, tabs as blanks, and cut at its start where the
/// first match would not be in sight in so many `columns`; with the places of the matches in that text.
fn shown_text(line: &GrepLine, columns: usize) -> (String, Vec<Range<usize>>) {
    let text = line.text.trim_end_matches(['\r', '\n']);
    let boundary = |mut at: usize| {
        at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (first, end) = line.marks.first().map_or((0, 0), |mark| (boundary(mark.start), boundary(mark.end)));
    let mut start = text.len() - text.trim_start_matches([' ', '\t']).len();
    start = start.min(first);
    let mut cut = false;
    let wide = |part: &str| part.chars().map(columns_of).sum::<usize>();
    if usize::from(line.starts_later) + wide(&text[start..end.max(start)]) > columns {
        // (the sign for what was cut takes a column; of a match that is longer than the column its start is in sight)
        let room = columns.checked_sub(wide(&text[first..end]) + 1);
        let mut left = room.unwrap_or(columns / 3).min(BEFORE_MATCH);
        let before = text[start..first].char_indices().rev();
        let kept = before.take_while(|&(_, character)| {
            let fits = columns_of(character) <= left;
            left = left.saturating_sub(columns_of(character));
            fits
        });
        let from = kept.last().map_or(first, |(at, _)| start + at);
        cut = from > start;
        start = from;
    }
    let mut shown = String::new();
    if cut || line.starts_later {
        shown.push('…');
    }
    // Where each byte of `text` from `start` on stands in `shown`.
    let mut places = vec![shown.len(); text.len() - start + 1];
    for (at, character) in text[start..].char_indices() {
        for byte in 0..character.len_utf8() {
            places[at + byte] = shown.len();
        }
        match character {
            '\t' => shown.push_str("    "),
            character if character.is_control() => shown.push('·'),
            character => shown.push(character),
        }
    }
    places[text.len() - start] = shown.len();
    if line.ends_earlier {
        shown.push('…');
    }
    let place = |at: usize| places[boundary(at).saturating_sub(start)];
    let mut marks: Vec<Range<usize>> = Vec::new();
    for mark in &line.marks {
        let range = place(mark.start)..place(mark.end);
        let free = marks.last().is_none_or(|last| last.end <= range.start);
        if !range.is_empty() && free {
            marks.push(range);
        }
    }
    (shown, marks)
}

impl Render for FindPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let title = self.title_row(&palette, window, cx);
        let toggles = self.toggles(&palette, window, cx);
        let find = self.find.read(cx);
        let count = find.rows().len();
        let summary = find.summary().clone();
        let notes = find.notes().to_vec();
        let hint = find.question().hint();
        let new_files = find.question().new_files;
        let commit = find.commit().map(|commit| commit.caption());
        let state = state::state_overlay("find-state", find.state(), &palette, cx);

        let list = uniform_list(
            "find-rows",
            count,
            cx.processor(|this: &mut FindPane, range: Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                range.filter_map(|index| this.row(index, framed, &palette, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        // (with no rows the handle still has the size of the list before)
        let bar = kit::scrollbar(&self.scroll, &palette).filter(|_| count > 0);

        let workflow = self.find.clone();
        let which_files: AnyElement = match commit {
            // A commit has no files on the disk: only its name stands there.
            Some(commit) => div()
                .id("find-commit")
                .flex_none()
                .truncate()
                .ml(px(12.))
                .mr(px(8.))
                .h(px(24.))
                .text_size(px(12.))
                .text_color(palette.text_muted)
                .child(crate::controls::a11y::text("find-commit-name", commit))
                .into_any_element(),
            None => div()
                .flex_none()
                .relative()
                .ml(px(12.))
                .mr(px(8.))
                .child(kit::probe("find:new-files"))
                .child(
                    CheckBox::new("find-new-files", "With new files", new_files)
                        .focus(&self.stops[4])
                        .help("Also the files that are not tracked and not ignored")
                        .on_toggle(move |on, _, cx| workflow.update(cx, |find, cx| find.set_new_files(on, cx))),
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(title)
            .child(
                div()
                    .flex_none()
                    .relative()
                    .mx(px(8.))
                    .child(kit::probe("find:field"))
                    .child(field_frame(&self.text, Some(ic::SEARCH), window, cx).pr(px(3.)).children(toggles)),
            )
            .children(hint.map(|hint| {
                div()
                    .id("find-hint")
                    .flex_none()
                    .ml(px(12.))
                    .mr(px(8.))
                    .mt(px(4.))
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .relative()
                    .child(kit::probe("find:hint"))
                    .child(crate::controls::a11y::text("find-hint-text", hint))
            }))
            .child(
                div().flex_none().relative().mx(px(8.)).my(px(6.)).child(kit::probe("find:folder")).child(field_frame(
                    &self.folder,
                    None,
                    window,
                    cx,
                )),
            )
            .child(which_files)
            .child(
                div()
                    .id("find-summary")
                    .a11y(A11y::status(summary.clone(), LiveSetting::Polite))
                    .flex_none()
                    .h(px(24.))
                    .ml(px(12.))
                    .mr(px(8.))
                    .flex()
                    .items_center()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .relative()
                    .child(kit::probe("find:summary"))
                    .when(!summary.is_empty(), |d| d.tooltip(tip(summary.clone())))
                    .child(summary),
            )
            .child(hline(palette.line))
            .child(
                div()
                    .id("find-list")
                    .a11y(A11y::list("Matching lines", count))
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(kit::probe("find:list"))
                    .child(list)
                    .children(bar)
                    .children(state),
            )
            .children(notes.into_iter().enumerate().map(|(at, note)| {
                div()
                    .id(("find-note", at))
                    .flex_none()
                    .ml(px(12.))
                    .mr(px(8.))
                    .py(px(2.))
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(crate::controls::a11y::text("find-note-text", note))
            }))
            .child(self.menu.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(pairs: &[(usize, usize)]) -> Vec<Range<usize>> {
        pairs.iter().map(|&(from, to)| from..to).collect()
    }

    fn line(text: &str, marks: &[(usize, usize)]) -> GrepLine {
        GrepLine {
            number: 1,
            column: 1,
            text: text.to_string(),
            marks: ranges(marks),
            starts_later: false,
            ends_earlier: false,
        }
    }

    #[test]
    fn a_line_is_shown_without_the_space_it_starts_with() {
        let marked = ("let foo = 1;".into(), ranges(&[(4, 7)]));
        assert_eq!(shown_text(&line("    let foo = 1;\r", &[(8, 11)]), 40), marked);
    }

    #[test]
    fn a_match_far_in_the_line_is_brought_into_sight() {
        let text = format!("{}needle after", "x".repeat(100));
        let (shown, marks) = shown_text(&line(&text, &[(100, 106)]), 40);
        assert!(shown.starts_with('…'), "{shown}");
        assert_eq!(&shown[marks[0].clone()], "needle");
        assert!(marks[0].start < 60, "{marks:?}");
    }

    /// Whatever the column's width, letters and place: the match, or the start of a long one, is among the columns that are
    /// seen, and a line that fits is not cut.
    #[test]
    fn a_match_is_in_sight_in_a_column_of_any_width() {
        let columns_in = |text: &str| text.chars().map(columns_of).sum::<usize>();
        for letter in ["x", "é", "東", "\t", "😀"] {
            for before in 0..60 {
                for (found, columns) in [("needle", 25), ("needle", 64), ("東京", 25), (&"n".repeat(90) as &str, 25)]
                {
                    let text = format!("  a{}{found} and more", letter.repeat(before));
                    let first = text.len() - found.len() - " and more".len();
                    let (shown, marks) = shown_text(&line(&text, &[(first, first + found.len())]), columns);
                    let case = format!("{letter:?} x {before}, {columns} columns: {shown:?} {marks:?}");
                    assert_eq!(&shown[marks[0].clone()], found, "{case}");
                    let end = columns_in(&shown[..marks[0].end]);
                    let start = columns_in(&shown[..marks[0].start]);
                    assert!(end <= columns || found.len() > 80 && start <= columns / 3 + 1, "{case}");
                    let whole = columns_in(text.trim_start().trim_end_matches(" and more"));
                    assert!(shown.starts_with('…') == (whole > columns) || found.len() > 80, "{case}");
                }
            }
        }
    }

    #[test]
    fn tabs_and_other_letters_keep_the_marks_on_the_match() {
        let (shown, marks) = shown_text(&line("é\tfoo\u{1}é", &[(3, 6), (7, 9)]), 40);
        assert_eq!(shown, "é    foo·é");
        assert_eq!(&shown[marks[0].clone()], "foo");
        assert_eq!(&shown[marks[1].clone()], "é");
    }

    #[test]
    fn a_mark_inside_a_letter_is_no_fault() {
        // (a pattern of bytes can match a part of a letter)
        let (shown, marks) = shown_text(&line("né", &[(1, 2)]), 40);
        assert_eq!(shown, "né");
        assert!(marks.iter().all(|mark| shown.is_char_boundary(mark.start) && shown.is_char_boundary(mark.end)));
    }

    #[test]
    fn a_cut_line_says_so_at_both_ends() {
        let cut = GrepLine { starts_later: true, ends_earlier: true, ..line("middle", &[(0, 3)]) };
        let (shown, marks) = shown_text(&cut, 40);
        assert_eq!(shown, "…middle…");
        assert_eq!(&shown[marks[0].clone()], "mid");
    }
}
