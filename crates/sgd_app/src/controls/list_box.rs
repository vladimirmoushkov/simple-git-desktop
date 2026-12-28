//! A framed list of selectable rows (C#: `ListBox Classes="plain"`): the profiles and the saved accounts. One row is
//! selected; a click selects it, a double click or Enter activates it, Delete removes it, Up, Down, Home and End move
//! the selection. The rows are the owner's elements (`row(index, selected)`); the list only frames, selects and scrolls.
//!
//! Accessibility: a list box named `label`; each row an option named by `name(index)` with its place and selection.
//! Focus stays on the list (as in Avalonia), and the selected row claims GPUI's active descendant, so a reader
//! announces the row as Up and Down move the selection.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, actions, div, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use crate::palette::Palette;

actions!(sg_list_box, [Up, Down, First, Last, Activate, Remove]);

pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("up", Up, Some("SgListBox")),
        KeyBinding::new("down", Down, Some("SgListBox")),
        KeyBinding::new("home", First, Some("SgListBox")),
        KeyBinding::new("end", Last, Some("SgListBox")),
        KeyBinding::new("enter", Activate, Some("SgListBox")),
        KeyBinding::new("delete", Remove, Some("SgListBox")),
    ]);
}

type RowFn = Rc<dyn Fn(usize, bool, &Palette) -> AnyElement>;
type NameFn = Rc<dyn Fn(usize) -> SharedString>;
type IndexFn = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct ListBox {
    id: ElementId,
    label: SharedString,
    focus: FocusHandle,
    count: usize,
    selected: Option<usize>,
    empty: Option<SharedString>,
    min_height: f32,
    max_height: f32,
    row: RowFn,
    name: NameFn,
    on_select: Option<IndexFn>,
    on_activate: Option<IndexFn>,
    on_remove: Option<IndexFn>,
}

impl ListBox {
    /// `label` names the list and `name(index)` each row for screen readers; `row` draws a row.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        focus: &FocusHandle,
        count: usize,
        selected: Option<usize>,
        name: impl Fn(usize) -> SharedString + 'static,
        row: impl Fn(usize, bool, &Palette) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            focus: focus.clone().tab_stop(true),
            count,
            selected,
            empty: None,
            min_height: 0.,
            max_height: f32::MAX,
            row: Rc::new(row),
            name: Rc::new(name),
            on_select: None,
            on_activate: None,
            on_remove: None,
        }
    }

    /// The text shown in the middle while the list has no rows.
    pub fn empty(mut self, text: impl Into<SharedString>) -> Self {
        self.empty = Some(text.into());
        self
    }

    pub fn height(mut self, min: f32, max: f32) -> Self {
        self.min_height = min;
        self.max_height = max;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// Enter or a double click.
    pub fn on_activate(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_activate = Some(Rc::new(handler));
        self
    }

    /// Delete.
    pub fn on_remove(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_remove = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ListBox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let Self {
            id,
            label,
            focus,
            count,
            selected,
            empty,
            min_height,
            max_height,
            row,
            name,
            on_select,
            on_activate,
            on_remove,
        } = self;
        let focused = focus.contains_focused(window, cx);
        let select = on_select.clone();
        let move_to = move |target: Option<usize>| {
            let select = select.clone();
            move |window: &mut Window, cx: &mut App| {
                if let (Some(select), Some(target)) = (&select, target) {
                    select(target, window, cx);
                }
            }
        };
        let last = count.checked_sub(1);
        let up = selected.map(|index| index.saturating_sub(1)).or(last);
        let down = selected.map(|index| (index + 1).min(count.saturating_sub(1))).or(last.map(|_| 0));
        let (go_up, go_down, go_first, go_last) =
            (move_to(up.filter(|_| count > 0)), move_to(down), move_to((count > 0).then_some(0)), move_to(last));
        let rows = (0..count).map(|index| {
            let is_selected = selected == Some(index);
            let (select, activate, focus) = (on_select.clone(), on_activate.clone(), focus.clone());
            div()
                .id(("list-row", index))
                .a11y(A11y::option(name(index), index, count, is_selected))
                .when(is_selected, |d| d.aria_active_descendant())
                .relative()
                .mx(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(is_selected, |d| d.bg(if focused { palette.row_selected } else { palette.row_selected_inactive }))
                .when(!is_selected, |d| d.hover(move |s| s.bg(palette.row_hover)))
                .on_click(move |event, window, cx| {
                    window.focus(&focus, cx);
                    if let Some(select) = &select {
                        select(index, window, cx);
                    }
                    if event.click_count() >= 2
                        && let Some(activate) = &activate
                    {
                        activate(index, window, cx);
                    }
                })
                .when(is_selected, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(5.))
                            .bottom(px(5.))
                            .w(px(2.))
                            .rounded(px(1.))
                            .bg(palette.accent),
                    )
                })
                .child(row(index, is_selected, &palette))
        });
        let (activate, remove) = (on_activate.clone(), on_remove.clone());
        div()
            .id(id)
            .key_context("SgListBox")
            .track_focus(&focus)
            .a11y(A11y::list(label, count))
            .on_action(move |_: &Up, window, cx| go_up(window, cx))
            .on_action(move |_: &Down, window, cx| go_down(window, cx))
            .on_action(move |_: &First, window, cx| go_first(window, cx))
            .on_action(move |_: &Last, window, cx| go_last(window, cx))
            .on_action(move |_: &Activate, window, cx| match (&activate, selected) {
                (Some(activate), Some(index)) => activate(index, window, cx),
                // Nothing to activate: Enter reaches the dialog's default button.
                _ => cx.propagate(),
            })
            .on_action(move |_: &Remove, window, cx| {
                if let (Some(remove), Some(index)) = (&remove, selected) {
                    remove(index, window, cx);
                }
            })
            .relative()
            .w_full()
            .min_h(px(min_height))
            .max_h(px(max_height))
            .rounded(px(6.))
            .bg(palette.surface_bg)
            .border_1()
            .border_color(if focused { palette.focus_ring } else { palette.line })
            .p(px(2.))
            .children(focused.then(crate::kit::reveal))
            .child(
                div()
                    .id("list-rows")
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .max_h(px(max_height - 6.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(empty.filter(|_| count == 0).map(|text| {
                div()
                    .absolute()
                    .size_full()
                    .top_0()
                    .left_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(14.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(super::a11y::text("list-empty", text))
            }))
    }
}
