//! A drop-down list (C#: `ComboBox`): a 28 px box showing the chosen item with a chevron; a click, Space, F4 or Alt+Down
//! opens the list below it; Up and Down change the choice (when closed) or move through the open list, Enter or a
//! click picks, Esc or a click outside closes. The owner reads the choice from `DropdownEvent::Selected`.
//!
//! Accessibility: a combo box named by its label, with the chosen item as its value and whether the list is open. The
//! open list is a list box of options with their place ("2 of 4"). Focus stays on the box while the list is open (as
//! in Avalonia), and the list is drawn deferred, outside the box's node, so GPUI's active descendant cannot point into
//! it; instead the box's value follows the highlighted item while the list is open, which readers announce.
//!
//! Searchable (`searchable`): a list of more than 8 items opens with a filter field at its top, and the focus goes
//! there. Typing filters with the title bar flyouts' rules (`SelectorFilter`: every word must match, label matches
//! first) and highlights the first match; Up and Down move through the matches, Enter picks, Escape closes and the
//! focus returns to the box. With nothing matching the list says so.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, anchored, canvas, deferred, div, point, prelude::*, px,
};

use sgd_workspace::selectors::SelectorFilter;

use super::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::kit::{ic, icon, middle_text, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};

/// The longest name that no list's width cuts: a longer one has a tooltip.
const WHOLE_UP_TO: usize = 24;

actions!(sg_dropdown, [Open, Next, Previous, Pick, Close]);

pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("space", Open, Some("SgDropdown && !DropdownOpen")),
        KeyBinding::new("f4", Open, Some("SgDropdown && !DropdownOpen")),
        KeyBinding::new("alt-down", Open, Some("SgDropdown && !DropdownOpen")),
        KeyBinding::new("down", Next, Some("SgDropdown")),
        KeyBinding::new("up", Previous, Some("SgDropdown")),
        KeyBinding::new("enter", Pick, Some("SgDropdown && DropdownOpen")),
        // Only where asked for: in a dialog Enter is the default button.
        KeyBinding::new("enter", Open, Some("SgDropdown && DropdownEnter && !DropdownOpen")),
        // In a filter field a space is text (several words narrow the list).
        KeyBinding::new("space", Pick, Some("SgDropdown && DropdownOpen && !DropdownSearch")),
        KeyBinding::new("escape", Close, Some("SgDropdown && DropdownOpen")),
        KeyBinding::new("f4", Close, Some("SgDropdown && DropdownOpen")),
    ]);
}

/// One entry: `key` identifies it, `label` is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropItem {
    pub key: SharedString,
    pub label: SharedString,
    /// A quieter second part after the label (an identity's email).
    pub detail: Option<SharedString>,
    /// A small icon before the label (the "new remote" row).
    pub icon: Option<&'static str>,
}

impl DropItem {
    pub fn new(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { key: key.into(), label: label.into(), detail: None, icon: None }
    }

    /// What a screen reader says for the item: the label, then the detail.
    pub fn accessible_text(&self) -> SharedString {
        match &self.detail {
            Some(detail) => format!("{}, {detail}", self.label).into(),
            None => self.label.clone(),
        }
    }

    pub fn icon(mut self, icon: Option<&'static str>) -> Self {
        self.icon = icon;
        self
    }

    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into).filter(|detail| !detail.is_empty());
        self
    }
}

/// A searchable list shows its filter field from this many items on (C#: more than 8).
pub const SEARCH_FROM: usize = 9;
/// The open list of a searchable drop-down is at least this wide, so the field and the names have room.
const SEARCH_MIN_WIDTH: f32 = 240.;
/// The widest a list that fits its rows grows.
const FIT_MAX_WIDTH: f32 = 420.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropdownEvent {
    /// The user chose the item with this key.
    Selected(SharedString),
}

pub struct Dropdown {
    open_on_enter: bool,
    fit_rows: bool,
    id: ElementId,
    label: SharedString,
    items: Vec<DropItem>,
    selected: Option<SharedString>,
    placeholder: SharedString,
    enabled: bool,
    open: bool,
    highlighted: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Where the box was drawn last frame (the list opens under it).
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The filter field's placeholder (also its name) when the drop-down is searchable.
    search_placeholder: Option<SharedString>,
    /// The filter field, made the first time a long list opens.
    search: Option<(Entity<TextInput>, Subscription)>,
    query: String,
    /// What the open list shows: indices into `items`, in the filter's order (all of them without a filter).
    shown: Vec<usize>,
}

impl EventEmitter<DropdownEvent> for Dropdown {}

impl Focusable for Dropdown {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Dropdown {
    /// `label` is the accessible name (the field's label).
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            open_on_enter: false,
            fit_rows: false,
            id: id.into(),
            label: label.into(),
            items: Vec::new(),
            selected: None,
            placeholder: SharedString::default(),
            enabled: true,
            open: false,
            highlighted: 0,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            bounds: Rc::default(),
            search_placeholder: None,
            search: None,
            query: String::new(),
            shown: Vec::new(),
        }
    }

    /// The list is as wide as its longest row needs, at least as wide as the box (and at most [`FIT_MAX_WIDTH`]):
    /// for a box that is only as wide as what it shows.
    pub fn list_fits_rows(mut self) -> Self {
        self.fit_rows = true;
        self
    }

    /// Enter opens the closed list too, as it opens the header's selectors. Not for a picker in a dialog.
    pub fn opens_on_enter(mut self) -> Self {
        self.open_on_enter = true;
        self
    }

    /// Gives a list of more than 8 items a filter field, named and labelled by `placeholder`.
    pub fn searchable(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.search_placeholder = Some(placeholder.into());
        self
    }

    /// Whether the open list has its filter field.
    pub fn is_searching(&self) -> bool {
        self.search_placeholder.is_some() && self.items.len() >= SEARCH_FROM
    }

    /// The labels the open list shows, in order (after the filter).
    pub fn shown_labels(&self) -> Vec<SharedString> {
        self.shown.iter().map(|&index| self.items[index].label.clone()).collect()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected_key(&self) -> Option<&SharedString> {
        self.selected.as_ref()
    }

    pub fn items(&self) -> &[DropItem] {
        &self.items
    }

    /// Takes the model's items, choice and enabled state (the owner calls it every frame it renders).
    pub fn sync(&mut self, items: &[DropItem], selected: Option<&SharedString>, enabled: bool, cx: &mut Context<Self>) {
        let changed = self.items != items || self.selected.as_ref() != selected || self.enabled != enabled;
        if !changed {
            return;
        }
        self.items = items.to_vec();
        self.selected = selected.cloned();
        if self.open {
            self.refilter();
            if !self.shown.contains(&self.highlighted) {
                self.highlighted = self.shown.first().copied().unwrap_or(0);
            }
        }
        if self.enabled != enabled {
            self.enabled = enabled;
            self.focus = self.focus.clone().tab_stop(enabled);
            if !enabled {
                self.open = false;
            }
        }
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.items.iter().position(|item| &item.key == key)
    }

    fn open_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled || self.items.is_empty() {
            return;
        }
        self.open = true;
        self.query.clear();
        self.refilter();
        self.highlighted = self.selected_index().unwrap_or(0);
        if self.is_searching() {
            let input = self.search_input(window, cx);
            input.update(cx, |input, cx| input.sync_text("", cx));
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
        self.reveal();
        cx.notify();
    }

    /// The filter field, made once and kept (its events filter, pick and close).
    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextInput> {
        if let Some((input, _)) = &self.search {
            return input.clone();
        }
        let placeholder = self.search_placeholder.clone().unwrap_or_default();
        let input = cx.new(|cx| TextInput::new(placeholder.clone(), cx).label(placeholder).tab_stop(false));
        let events = cx.subscribe_in(&input, window, |this, input, event: &TextInputEvent, window, cx| match event {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                this.set_query(text, cx);
            }
            TextInputEvent::Confirm => this.pick(window, cx),
            TextInputEvent::Cancel => this.close_list(window, cx),
        });
        self.search = Some((input.clone(), events));
        input
    }

    /// Filters the open list: the first match is highlighted (the chosen item again when the filter is cleared).
    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.query == query {
            return;
        }
        self.query = query;
        self.refilter();
        self.highlighted = if self.query.trim().is_empty() {
            self.selected_index().unwrap_or(0)
        } else {
            self.shown.first().copied().unwrap_or(self.highlighted)
        };
        self.reveal();
        cx.notify();
    }

    fn refilter(&mut self) {
        let search: Vec<String> = self
            .items
            .iter()
            .map(|item| match &item.detail {
                Some(detail) => format!("{}\n{detail}", item.label),
                None => item.label.to_string(),
            })
            .collect();
        let rows: Vec<(usize, &str, &str)> = self
            .items
            .iter()
            .zip(&search)
            .enumerate()
            .map(|(index, (item, search))| (index, item.label.as_ref(), search.as_str()))
            .collect();
        let shown: Vec<usize> = SelectorFilter::apply_by(&rows, Some(&self.query), |row| (row.1, row.2))
            .into_iter()
            .map(|row| row.0)
            .collect();
        self.shown = shown;
    }

    /// Scrolls the highlighted item into view.
    fn reveal(&self) {
        if let Some(position) = self.shown.iter().position(|&index| index == self.highlighted) {
            self.scroll.scroll_to_item(position);
        }
    }

    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(index) else { return };
        let key = item.key.clone();
        self.selected = Some(key.clone());
        self.close_list(window, cx);
        cx.emit(DropdownEvent::Selected(key));
        cx.notify();
    }

    fn on_open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        self.open_list(window, cx);
    }

    fn on_close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(window, cx);
    }

    fn on_next(&mut self, _: &Next, window: &mut Window, cx: &mut Context<Self>) {
        self.step(1, window, cx);
    }

    fn on_previous(&mut self, _: &Previous, window: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, window, cx);
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled || self.items.is_empty() {
            return;
        }
        if self.open {
            if self.shown.is_empty() {
                return;
            }
            let last = self.shown.len() as isize - 1;
            let position = match self.shown.iter().position(|&index| index == self.highlighted) {
                Some(position) => (position as isize + delta).clamp(0, last) as usize,
                None => 0,
            };
            self.highlighted = self.shown[position];
            self.scroll.scroll_to_item(position);
            cx.notify();
        } else {
            let last = self.items.len() as isize - 1;
            let next = match self.selected_index() {
                Some(index) => (index as isize + delta).clamp(0, last) as usize,
                None => 0,
            };
            if self.selected_index() != Some(next) {
                self.choose(next, window, cx);
            }
        }
    }

    fn on_pick(&mut self, _: &Pick, window: &mut Window, cx: &mut Context<Self>) {
        self.pick(window, cx);
    }

    /// Picks the highlighted item if the list shows it (a filter with no match picks nothing).
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.contains(&self.highlighted) {
            self.choose(self.highlighted, window, cx);
        }
    }
}

impl Render for Dropdown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let focused = self.focus.is_focused(window);
        let enabled = self.enabled;
        let (label, label_detail, label_icon) = self
            .selected_index()
            .map(|index| {
                let item = &self.items[index];
                (item.label.clone(), item.detail.clone(), item.icon)
            })
            .unwrap_or_else(|| (self.placeholder.clone(), None, None));
        let label_detail_none = label_detail.is_none();
        let (bg, border, fg) = if !enabled {
            (palette.panel_alt_bg, palette.line, palette.text_disabled)
        } else if focused || self.open {
            (palette.field_bg, palette.focus_ring, palette.text)
        } else {
            (palette.field_bg, palette.line_strong, palette.text)
        };
        let searching = self.open && self.is_searching();
        let context = match (self.open, searching) {
            (true, true) => "SgDropdown DropdownOpen DropdownSearch",
            (true, false) => "SgDropdown DropdownOpen",
            _ if self.open_on_enter => "SgDropdown DropdownEnter",
            _ => "SgDropdown",
        };
        let count = self.shown.len();
        let spoken_item =
            if self.open { self.items.get(self.highlighted) } else { self.selected_index().map(|i| &self.items[i]) };
        let spoken = spoken_item.map(DropItem::accessible_text).unwrap_or_default();
        let bounds_cell = self.bounds.clone();
        let bounds = bounds_cell.get();
        let search = self.search.as_ref().map(|(input, _)| input.clone()).filter(|_| searching);
        let list = self.open.then(|| {
            let rows = self.shown.iter().enumerate().map(|(position, &index)| {
                let item = &self.items[index];
                let chosen = self.selected.as_ref() == Some(&item.key);
                let highlighted = index == self.highlighted;
                div()
                    .id(("drop-item", index))
                    .a11y(A11y::option(item.accessible_text(), position, count, highlighted))
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_h(px(32.))
                    .px(px(11.))
                    .mx(px(4.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(palette.text)
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(palette.row_selected))
                    .when(!chosen && highlighted, |d| d.bg(palette.row_hover))
                    .when(!chosen && !highlighted, |d| d.hover(move |s| s.bg(palette.row_hover)))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.highlighted != index {
                            this.highlighted = index;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(index, window, cx)))
                    .children(
                        item.icon.map(|path| div().flex_none().mr(px(6.)).child(icon(path, 13., palette.text_muted))),
                    )
                    // A long name keeps both ends; the tooltip has it whole.
                    .child(div().min_w(px(0.)).flex().child(middle_text(item.label.clone(), palette.text)))
                    .when(item.label.chars().count() > WHOLE_UP_TO, |d| d.tooltip(tip(item.label.clone())))
                    // The name gives way; the short note after it stays whole.
                    .children(item.detail.clone().map(|detail| {
                        div().flex_none().ml(px(8.)).text_size(px(12.)).text_color(palette.text_muted).child(detail)
                    }))
            });
            let nothing = (searching && self.shown.is_empty()).then(|| {
                let text: SharedString = format!("Nothing matches “{}”", self.query.trim()).into();
                div()
                    .id("drop-nothing")
                    .a11y(A11y::status(text.clone(), LiveSetting::Polite))
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(text)
            });
            let width = if searching { bounds.size.width.max(px(SEARCH_MIN_WIDTH)) } else { bounds.size.width };
            let fit_rows = self.fit_rows;
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.), px(2.)))
                    .child(
                        div()
                            .id("drop-popup")
                            .occlude()
                            .when(!fit_rows, |d| d.w(width))
                            .when(fit_rows, |d| d.min_w(width).max_w(width.max(px(FIT_MAX_WIDTH))))
                            .relative()
                            .child(crate::kit::probe("dropdown:popup"))
                            .flex()
                            .flex_col()
                            .rounded(px(8.))
                            .bg(palette.raised_bg)
                            .border_1()
                            .border_color(palette.popup_line)
                            .shadow_lg()
                            .on_mouse_down_out(cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                // A press on the box itself is its own toggle.
                                if !bounds.contains(&event.position) {
                                    this.close_list(window, cx);
                                }
                            }))
                            .children(search.map(|input| {
                                div()
                                    .relative()
                                    .flex_none()
                                    .mx(px(8.))
                                    .mt(px(8.))
                                    .mb(px(4.))
                                    .child(field_frame(&input, Some(ic::SEARCH), window, cx))
                                    .child(crate::kit::probe("dropdown:filter"))
                            }))
                            .child(
                                div()
                                    .id("drop-list")
                                    .a11y(A11y::list(self.label.clone(), count))
                                    .max_h(px(320.))
                                    .py(px(4.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .children(rows)
                                    .children(nothing),
                            ),
                    ),
            )
            .with_priority(1)
        });
        div()
            .id(self.id.clone())
            .key_context(context)
            .track_focus(&self.focus)
            .a11y(A11y::combo_box(self.label.clone(), spoken, self.open).disabled(!enabled))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_close))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_pick))
            .relative()
            .w_full()
            .child(
                div()
                    .id("drop-box")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .h(px(28.))
                    .pl(px(8.))
                    .pr(px(10.))
                    .rounded(px(6.))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .relative()
                    .children(focused.then(crate::kit::reveal))
                    .text_size(px(13.))
                    .text_color(fg)
                    .when(enabled, |d| d.cursor_pointer())
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                        // With Enter bound, the click that the key makes on its release would close the list again.
                        if !this.enabled || (this.open_on_enter && matches!(event, gpui::ClickEvent::Keyboard(_))) {
                            return;
                        }
                        window.focus(&this.focus, cx);
                        if this.open {
                            this.close_list(window, cx);
                        } else {
                            this.open_list(window, cx);
                        }
                    }))
                    .children(
                        label_icon.map(|path| div().flex_none().mr(px(-2.)).child(icon(path, 13., palette.text_muted))),
                    )
                    .child(div().min_w(px(0.)).flex().child(middle_text(label.clone(), fg)))
                    .children(label_detail.map(|detail| {
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(detail)
                    }))
                    // The detail takes the spare room itself; without one a spacer keeps the chevron at the right.
                    .when(label_detail_none, |d| d.child(div().flex_1()))
                    .child(icon(
                        ic::CHEVRON_COMBO,
                        12.,
                        if enabled { palette.text_muted } else { palette.text_disabled },
                    ))
                    .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().size_full()),
            )
            .children(list)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    const BRANCHES: [&str; 10] = [
        "main",
        "docs/cleanup",
        "feature/redirect-table",
        "hotfix/redirects",
        "spike/old-idea",
        "origin/main",
        "origin/docs/cleanup",
        "origin/feature/search",
        "release/1.0",
        "cleanup-old-tests",
    ];

    fn items(names: &[&str]) -> Vec<DropItem> {
        names.iter().map(|name| DropItem::new(*name, *name)).collect()
    }

    /// A drop-down in a window with the keys bound, its items synced and the focus on its box; and what it chose.
    fn open_window<'a>(
        cx: &'a mut TestAppContext,
        names: &[&str],
    ) -> (Entity<Dropdown>, &'a mut VisualTestContext, Rc<RefCell<Vec<SharedString>>>) {
        cx.update(|cx| {
            cx.set_global(Palette::light());
            bind_keys(cx);
            crate::text_input::bind_keys(cx);
        });
        let (dropdown, window) =
            cx.add_window_view(|_, cx| Dropdown::new("branches", "History of", cx).searchable("Find a branch"));
        let items = items(names);
        dropdown.update_in(window, |dropdown, window, cx| {
            dropdown.sync(&items, Some(&"main".into()), true, cx);
            window.focus(&dropdown.focus_handle(cx), cx);
        });
        let chosen: Rc<RefCell<Vec<SharedString>>> = Rc::default();
        let sink = chosen.clone();
        window.update(|_, cx| {
            cx.subscribe(&dropdown, move |_, event: &DropdownEvent, _| {
                let DropdownEvent::Selected(key) = event;
                sink.borrow_mut().push(key.clone());
            })
            .detach()
        });
        window.run_until_parked();
        (dropdown, window, chosen)
    }

    fn shown(dropdown: &Entity<Dropdown>, window: &mut VisualTestContext) -> Vec<String> {
        dropdown
            .read_with(window, |dropdown, _| dropdown.shown_labels().iter().map(|label| label.to_string()).collect())
    }

    #[gpui::test]
    fn a_long_list_filters_as_you_type_and_enter_picks_the_highlighted_match(cx: &mut TestAppContext) {
        let (dropdown, window, chosen) = open_window(cx, &BRANCHES);
        window.simulate_keystrokes("space");
        let (open, searching) = dropdown.read_with(window, |d, _| (d.is_open(), d.is_searching()));
        assert!(open && searching, "a list of {} items opens with its filter field", BRANCHES.len());
        assert_eq!(shown(&dropdown, window).len(), BRANCHES.len());
        let filter_focused = window.update(|window, cx| {
            let dropdown = dropdown.read(cx);
            let (input, _) = dropdown.search.as_ref().unwrap();
            input.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(filter_focused, "the focus goes to the filter field");

        // The title flyouts' rules: the name that starts with it, then those with a word that does, in list order.
        window.simulate_input("clean");
        assert_eq!(shown(&dropdown, window), ["cleanup-old-tests", "docs/cleanup", "origin/docs/cleanup"]);
        // Down moves through the matches; Enter picks; the list closes and the focus is back on the box.
        window.simulate_keystrokes("down enter");
        assert_eq!(chosen.borrow().as_slice(), [SharedString::from("docs/cleanup")]);
        let (open, focused) =
            window.update(|window, cx| (dropdown.read(cx).is_open(), dropdown.read(cx).focus.is_focused(window)));
        assert!(!open && focused, "the list closed and the focus returned to the box");

        // Opening again shows everything; several words narrow the list (a space is text in the filter).
        window.simulate_keystrokes("space");
        assert_eq!(shown(&dropdown, window).len(), BRANCHES.len(), "the old filter is gone");
        window.simulate_input("origin docs");
        assert_eq!(shown(&dropdown, window), ["origin/docs/cleanup"]);
        // Nothing matches: the list says so, and Enter picks nothing.
        window.simulate_input(" zzz");
        assert!(shown(&dropdown, window).is_empty());
        window.simulate_keystrokes("enter");
        assert_eq!(chosen.borrow().len(), 1, "a filter with no match picks nothing");
        // Escape closes without a change.
        window.simulate_keystrokes("escape");
        let (open, selected) = dropdown.read_with(window, |d, _| (d.is_open(), d.selected_key().cloned()));
        assert!(!open);
        assert_eq!(selected.as_deref(), Some("docs/cleanup"));
    }

    #[gpui::test]
    fn a_short_list_has_no_filter_and_space_picks(cx: &mut TestAppContext) {
        let (dropdown, window, chosen) = open_window(cx, &BRANCHES[..SEARCH_FROM - 1]);
        window.simulate_keystrokes("space");
        let (open, searching) = dropdown.read_with(window, |d, _| (d.is_open(), d.is_searching()));
        assert!(open && !searching, "8 items need no filter");
        window.simulate_keystrokes("down space");
        assert_eq!(chosen.borrow().as_slice(), [SharedString::from("docs/cleanup")]);
    }
}
