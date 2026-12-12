//! A drop-down list (C#: `ComboBox`): a 28 px box showing the chosen item with a chevron; a click, Space, F4 or Alt+Down
//! opens the list below it; Up and Down change the choice (when closed) or move through the open list, Enter or a
//! click picks, Esc or a click outside closes. The owner reads the choice from `DropdownEvent::Selected`.
//!
//! Accessibility: a combo box named by its label, with the chosen item as its value and whether the list is open. The
//! open list is a list box of options with their place ("2 of 4"). Focus stays on the box while the list is open (as
//! in Avalonia), and the list is drawn deferred, outside the box's node, so GPUI's active descendant cannot point into
//! it; instead the box's value follows the highlighted item while the list is open, which readers announce.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, ElementId, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, actions, anchored, canvas, deferred, div, point, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use crate::kit::{ic, icon};
use crate::palette::Palette;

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
        KeyBinding::new("space", Pick, Some("SgDropdown && DropdownOpen")),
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropdownEvent {
    /// The user chose the item with this key.
    Selected(SharedString),
}

pub struct Dropdown {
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
        }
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

    fn open_list(&mut self, cx: &mut Context<Self>) {
        if !self.enabled || self.items.is_empty() {
            return;
        }
        self.open = true;
        self.highlighted = self.selected_index().unwrap_or(0);
        cx.notify();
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

    fn on_open(&mut self, _: &Open, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_list(cx);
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
            let last = self.items.len() as isize - 1;
            self.highlighted = (self.highlighted as isize + delta).clamp(0, last) as usize;
            self.scroll.scroll_to_item(self.highlighted);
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
        self.choose(self.highlighted, window, cx);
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
        let context = if self.open { "SgDropdown DropdownOpen" } else { "SgDropdown" };
        let count = self.items.len();
        let spoken_item =
            if self.open { self.items.get(self.highlighted) } else { self.selected_index().map(|i| &self.items[i]) };
        let spoken = spoken_item.map(DropItem::accessible_text).unwrap_or_default();
        let bounds_cell = self.bounds.clone();
        let bounds = bounds_cell.get();
        let list = self.open.then(|| {
            let rows = self.items.iter().enumerate().map(|(index, item)| {
                let chosen = self.selected.as_ref() == Some(&item.key);
                let highlighted = index == self.highlighted;
                div()
                    .id(("drop-item", index))
                    .a11y(A11y::option(item.accessible_text(), index, count, highlighted))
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
                    .child(div().truncate().child(item.label.clone()))
                    .children(item.detail.clone().map(|detail| {
                        div().ml(px(8.)).truncate().text_size(px(12.)).text_color(palette.text_muted).child(detail)
                    }))
            });
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.), px(2.)))
                    .child(
                        div()
                            .id("drop-list")
                            .a11y(A11y::list(self.label.clone(), count))
                            .occlude()
                            .w(bounds.size.width)
                            .max_h(px(320.))
                            .py(px(4.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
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
                            .children(rows),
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
                    .text_size(px(13.))
                    .text_color(fg)
                    .when(enabled, |d| d.cursor_pointer())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !this.enabled {
                            return;
                        }
                        window.focus(&this.focus, cx);
                        if this.open {
                            this.close_list(window, cx);
                        } else {
                            this.open_list(cx);
                        }
                    }))
                    .children(
                        label_icon.map(|path| div().flex_none().mr(px(-2.)).child(icon(path, 13., palette.text_muted))),
                    )
                    .child(div().truncate().child(label))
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
