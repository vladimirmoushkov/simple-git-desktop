//! The flyout of the repository, worktree and branch chips (`Controls/SelectorPanel.axaml`): a search field that
//! filters, two-line rows with tags and hover actions, an optional footer, keyboard Up/Down/Enter/Escape.

use gpui::{
    Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, Styled, Window, actions, div, prelude::*, px,
};

use crate::kit::{self, icon, tag};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};

actions!(sg_selector, [SelectNext, SelectPrev]);

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("down", SelectNext, Some("SgSelector")),
        gpui::KeyBinding::new("up", SelectPrev, Some("SgSelector")),
    ]);
}

#[derive(Clone, Debug, Default)]
pub struct SelItem {
    pub title: SharedString,
    pub detail: Option<SharedString>,
    pub subtitle: Option<SharedString>,
    pub tags: Vec<&'static str>,
    pub current: bool,
    /// Row actions (icon path, tooltip), shown on hover and on the cursor row; inert.
    pub actions: Vec<(&'static str, &'static str)>,
}

#[derive(Clone, Debug)]
pub enum SelectorEvent {
    /// The row with this index in the original item list was chosen.
    Chosen(usize),
}

pub struct Selector {
    items: Vec<SelItem>,
    visible: Vec<usize>,
    cursor: usize,
    input: Entity<TextInput>,
    footer: Vec<(&'static str, &'static str)>,
    empty_message: &'static str,
    width: f32,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subscription: gpui::Subscription,
}

impl EventEmitter<SelectorEvent> for Selector {}
impl EventEmitter<DismissEvent> for Selector {}

impl Focusable for Selector {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Selector {
    pub fn new(
        placeholder: &'static str,
        items: Vec<SelItem>,
        footer: Vec<(&'static str, &'static str)>,
        empty_message: &'static str,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(placeholder, cx));
        let subscription = cx.subscribe(&input, |this, _input, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed => this.refilter(cx),
            TextInputEvent::Confirm => this.choose(cx),
            TextInputEvent::Cancel => cx.emit(DismissEvent),
        });
        let focus = cx.focus_handle();
        window.focus(&input.read(cx).focus_handle(cx), cx);
        let mut this = Selector {
            visible: (0..items.len()).collect(),
            items,
            cursor: 0,
            input,
            footer,
            empty_message,
            width,
            scroll: ScrollHandle::new(),
            focus,
            _subscription: subscription,
        };
        this.cursor = this.visible.iter().position(|&i| this.items[i].current).unwrap_or(0);
        this
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().trim().to_lowercase();
        self.visible = (0..self.items.len())
            .filter(|&i| {
                query.is_empty() || {
                    let item = &self.items[i];
                    item.title.to_lowercase().contains(&query)
                        || item.detail.as_ref().is_some_and(|d| d.to_lowercase().contains(&query))
                        || item.subtitle.as_ref().is_some_and(|d| d.to_lowercase().contains(&query))
                }
            })
            .collect();
        self.cursor =
            if query.is_empty() { self.visible.iter().position(|&i| self.items[i].current).unwrap_or(0) } else { 0 };
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        if let Some(&index) = self.visible.get(self.cursor) {
            cx.emit(SelectorEvent::Chosen(index));
        }
    }

    fn select_next(&mut self, _: &SelectNext, _window: &mut Window, cx: &mut Context<Self>) {
        if self.cursor + 1 < self.visible.len() {
            self.cursor += 1;
            self.scroll.scroll_to_item(self.cursor);
            cx.notify();
        }
    }

    fn select_prev(&mut self, _: &SelectPrev, _window: &mut Window, cx: &mut Context<Self>) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.scroll.scroll_to_item(self.cursor);
            cx.notify();
        }
    }
}

impl Render for Selector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let cursor = self.cursor;
        let rows = self.visible.iter().enumerate().map(|(position, &index)| {
            let item = &self.items[index];
            let selected = position == cursor;
            let actions = item.actions.clone();
            div()
                .id(("selector-row", index))
                .group("selector-row")
                .relative()
                .mx(px(4.))
                .my(px(1.))
                .rounded(px(4.))
                .pl(px(12.))
                .pr(px(6.))
                .min_h(px(26.))
                .flex()
                .flex_row()
                .items_center()
                .cursor_pointer()
                .when(selected, |d| d.bg(palette.row_selected))
                .when(!selected, |d| d.hover(move |s| s.bg(palette.row_hover)))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.cursor != position {
                        this.cursor = position;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cursor = position;
                    this.choose(cx);
                }))
                .when(selected, |d| {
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
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .py(px(5.))
                        .min_h(px(22.))
                        .justify_center()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .max_w(px(260.))
                                        .truncate()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(palette.text)
                                        .child(item.title.clone()),
                                )
                                .children(item.detail.clone().map(|detail| {
                                    div()
                                        .min_w(px(0.))
                                        .max_w(px(200.))
                                        .truncate()
                                        .text_color(palette.text_muted)
                                        .child(detail)
                                }))
                                .children(item.tags.iter().map(|text| tag(*text, &palette))),
                        )
                        .children(item.subtitle.clone().map(|subtitle| {
                            // Paths trim at the start ("…\dev\orchard"): GPUI has no prefix ellipsis, so show the end of it.
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(subtitle)
                        })),
                )
                .when(!actions.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(2.))
                            .flex_none()
                            .ml(px(8.))
                            .invisible()
                            .when(selected, |a| a.visible())
                            .group_hover("selector-row", |a| a.visible())
                            .children(actions.into_iter().enumerate().map(|(n, (path, text))| {
                                kit::icon_button(
                                    ("selector-action", n),
                                    path,
                                    14.,
                                    22.,
                                    palette.text_muted,
                                    palette.row_selected_inactive,
                                    palette.text,
                                    4.,
                                )
                                .tooltip(kit::tip(text))
                            })),
                    )
                })
        });
        let empty = self.visible.is_empty();
        let footer = self.footer.clone();
        let search = field_frame(&self.input, Some(kit::ic::SEARCH), window, cx);

        div()
            .key_context("SgSelector")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .w(px(self.width))
            .max_h(px(420.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(palette.raised_bg)
            .border_1()
            .border_color(palette.popup_line)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(palette.text)
            .child(div().flex_none().mx(px(8.)).mt(px(8.)).mb(px(6.)).child(search))
            .child(
                div()
                    .id("selector-rows")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pb(px(4.))
                    .children(rows)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .p(px(16.))
                                .text_size(px(12.))
                                .text_color(palette.text_muted)
                                .flex()
                                .justify_center()
                                .child(self.empty_message),
                        )
                    }),
            )
            .when(!footer.is_empty(), |d| {
                d.child(kit::hline(palette.line)).child(div().flex_none().p(px(4.)).children(
                    footer.into_iter().enumerate().map(|(n, (path, label))| {
                        div()
                            .id(("selector-footer", n))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .h(px(30.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .child(icon(path, 15., palette.text_muted))
                            .child(label)
                    }),
                ))
            })
    }
}
