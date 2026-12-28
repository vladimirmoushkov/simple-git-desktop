//! An editable combo box (C#: `ComboBox IsEditable="True"`): a text box with a chevron that opens a list of suggestions
//! (the Git and editor candidates, the HTTPS accounts). Typing edits the text; picking a suggestion replaces it. Down
//! or Alt+Down opens the list, Up and Down move through it, Enter picks, Esc closes it (a second Esc cancels the
//! dialog). The owner reads `ComboTextEvent`s.
//!
//! Accessibility: a combo box named by its label, with the text as its value and whether the list is open; the text
//! field inside it carries the same name (it has the focus). The open list is a list box of options.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, actions, anchored, canvas, deferred, div, point, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use crate::kit::{ic, icon};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};

actions!(sg_combo_text, [Open, Next, Previous]);

pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("alt-down", Open, Some("SgCombo")),
        KeyBinding::new("down", Next, Some("SgCombo")),
        KeyBinding::new("up", Previous, Some("SgCombo")),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComboTextEvent {
    /// The text changed (typed or picked).
    Changed(String),
    /// Enter in the box with the list closed.
    Confirm,
    /// Esc in the box with the list closed.
    Cancel,
    /// The user asked for the list (the owner may load the suggestions now).
    Opened,
}

pub struct ComboText {
    id: ElementId,
    input: Entity<TextInput>,
    items: Vec<SharedString>,
    mono: bool,
    enabled: bool,
    open: bool,
    highlighted: usize,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    label: SharedString,
    _subscription: Subscription,
}

impl EventEmitter<ComboTextEvent> for ComboText {}

impl Focusable for ComboText {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle_ref().clone()
    }
}

impl ComboText {
    /// `label` is the accessible name; `placeholder` shows while the box is empty.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        mono: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let label: SharedString = label.into();
        let input = cx.new(|cx| TextInput::new(placeholder, cx).tab_stop(true).label(label.clone()));
        let subscription = cx.subscribe(&input, |this, input, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                cx.emit(ComboTextEvent::Changed(text));
            }
            TextInputEvent::Confirm => {
                if this.open {
                    this.pick_highlighted(cx);
                } else {
                    cx.emit(ComboTextEvent::Confirm);
                }
            }
            TextInputEvent::Cancel => {
                if this.open {
                    this.open = false;
                    cx.notify();
                } else {
                    cx.emit(ComboTextEvent::Cancel);
                }
            }
        });
        Self {
            id: id.into(),
            input,
            items: Vec::new(),
            mono,
            enabled: true,
            open: false,
            highlighted: 0,
            bounds: Rc::default(),
            label,
            _subscription: subscription,
        }
    }

    /// Takes the model's text, suggestions and enabled state (the owner calls it every frame it renders).
    pub fn sync(&mut self, text: &str, items: &[String], enabled: bool, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.sync_text(text, cx);
            if input.is_disabled() == enabled {
                input.set_disabled(!enabled, cx);
            }
        });
        let same = self.items.len() == items.len() && self.items.iter().zip(items).all(|(a, b)| a.as_ref() == b);
        if !same {
            self.items = items.iter().map(|item| SharedString::from(item.clone())).collect();
            cx.notify();
        }
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.open = false;
            }
            cx.notify();
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    fn open_list(&mut self, cx: &mut Context<Self>) {
        if self.enabled {
            self.open = true;
            self.highlighted = 0;
            cx.emit(ComboTextEvent::Opened);
            cx.notify();
        }
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(index).cloned() else { return };
        self.open = false;
        self.input.update(cx, |input, cx| input.set_text(&item, cx));
        let handle = self.input.read(cx).focus_handle_ref().clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    fn pick_highlighted(&mut self, cx: &mut Context<Self>) {
        let index = self.highlighted;
        let Some(item) = self.items.get(index).cloned() else {
            self.open = false;
            cx.notify();
            return;
        };
        self.open = false;
        self.input.update(cx, |input, cx| input.set_text(&item, cx));
        cx.notify();
    }

    fn on_open(&mut self, _: &Open, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_list(cx);
    }

    fn on_next(&mut self, _: &Next, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.open_list(cx);
        } else if self.highlighted + 1 < self.items.len() {
            self.highlighted += 1;
            cx.notify();
        }
    }

    fn on_previous(&mut self, _: &Previous, _window: &mut Window, cx: &mut Context<Self>) {
        if self.open && self.highlighted > 0 {
            self.highlighted -= 1;
            cx.notify();
        }
    }
}

impl Render for ComboText {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (focused, disabled) = {
            let input = self.input.read(cx);
            (input.focus_handle_ref().is_focused(window), input.is_disabled())
        };
        let (bg, border) = if disabled {
            (palette.panel_alt_bg, palette.line)
        } else if focused || self.open {
            (palette.field_bg, palette.focus_ring)
        } else {
            (palette.field_bg, palette.line_strong)
        };
        let bounds_cell = self.bounds.clone();
        let bounds = bounds_cell.get();
        let count = self.items.len();
        let list = (self.open && !self.items.is_empty()).then(|| {
            let rows = self.items.iter().enumerate().map(|(index, item)| {
                let highlighted = index == self.highlighted;
                div()
                    .id(("combo-item", index))
                    .a11y(A11y::option(item.clone(), index, count, highlighted))
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_h(px(32.))
                    .px(px(11.))
                    .mx(px(4.))
                    .rounded(px(4.))
                    .text_size(px(12.5))
                    .font_family(crate::assets::MONO_FONT)
                    .text_color(palette.text)
                    .cursor_pointer()
                    .when(highlighted, |d| d.bg(palette.row_hover))
                    .when(!highlighted, |d| d.hover(move |s| s.bg(palette.row_hover)))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.highlighted != index {
                            this.highlighted = index;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(index, window, cx)))
                    .child(div().truncate().child(item.clone()))
            });
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.), px(2.)))
                    .child(
                        div()
                            .id("combo-list")
                            .a11y(A11y::list(self.label.clone(), count))
                            .occlude()
                            .w(bounds.size.width)
                            .max_h(px(320.))
                            .py(px(4.))
                            .overflow_y_scroll()
                            .rounded(px(8.))
                            .bg(palette.raised_bg)
                            .border_1()
                            .border_color(palette.popup_line)
                            .shadow_lg()
                            .on_mouse_down_out(cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                if !bounds.contains(&event.position) {
                                    this.open = false;
                                    cx.notify();
                                }
                            }))
                            .children(rows),
                    ),
            )
            .with_priority(1)
        });
        let enabled = self.enabled;
        div()
            .id(self.id.clone())
            .key_context("SgCombo")
            // The box and, inside it, the text field (named alike) that has the focus.
            .a11y(
                A11y::combo_box(self.label.clone(), self.input.read(cx).text().to_string(), self.open)
                    .disabled(!self.enabled),
            )
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_previous))
            .relative()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .h(px(28.))
                    .pl(px(8.))
                    .pr(px(2.))
                    .rounded(px(6.))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .relative()
                    .children(focused.then(crate::kit::reveal))
                    .when(self.mono, |d| d.font_family(crate::assets::MONO_FONT).text_size(px(12.5)))
                    .when(!self.mono, |d| d.text_size(px(13.)))
                    .child(self.input.clone())
                    .child(
                        div()
                            .id("combo-chevron")
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.))
                            .rounded(px(4.))
                            .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(palette.row_hover)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.enabled {
                                    return;
                                }
                                let handle = this.input.read(cx).focus_handle_ref().clone();
                                window.focus(&handle, cx);
                                if this.open {
                                    this.open = false;
                                    cx.notify();
                                } else {
                                    this.open_list(cx);
                                }
                            }))
                            .child(icon(
                                ic::CHEVRON_COMBO,
                                12.,
                                if enabled { palette.text_muted } else { palette.text_disabled },
                            )),
                    )
                    .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().size_full()),
            )
            .children(list)
    }
}
