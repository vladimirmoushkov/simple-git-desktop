//! The body of "Abort merge": what is lost, and the files that lose it. Ten show; the others come by scrolling, with
//! the wheel or, once Tab has reached the list, with the arrows and Page Up/Down.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled, Subscription, UniformListScrollHandle, Window,
    div, point, px, uniform_list,
};
use sgd_workspace::workflow::AbortMergeDialog;

use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::button::ring_visible;
use crate::kit::{self, middle_text, tip};
use crate::palette::Palette;

const SHOWN: usize = 10;
/// A row: the name, or with a folder the name and the folder on a line of its own.
const ROW: f32 = 22.;
const ROW_WITH_FOLDER: f32 = 36.;

/// Rows are all as high as the list's tallest one (`uniform_list`).
fn row_height(paths: &[SharedString]) -> f32 {
    if paths.iter().any(|path| path.contains('/')) { ROW_WITH_FOLDER } else { ROW }
}

pub struct AbortMergeView {
    dialog: Entity<AbortMergeDialog>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscription: Subscription,
}

impl AbortMergeView {
    pub fn new(dialog: Entity<AbortMergeDialog>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&dialog, |_, _, cx| cx.notify());
        let focus = cx.focus_handle().tab_stop(true);
        AbortMergeView { dialog, focus, scroll: UniformListScrollHandle::new(), _subscription: subscription }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let rows = match event.keystroke.key.as_str() {
            "up" => -1.,
            "down" => 1.,
            "pageup" => -(SHOWN as f32),
            "pagedown" => SHOWN as f32,
            "home" => -f32::MAX,
            "end" => f32::MAX,
            _ => return,
        };
        let base = self.scroll.0.borrow().base_handle.clone();
        let row = row_height(&self.dialog.read(cx).paths());
        let y = (base.offset().y.as_f32() - rows * row).clamp(-base.max_offset().y.as_f32(), 0.);
        base.set_offset(point(base.offset().x, px(y)));
        cx.stop_propagation();
        cx.notify();
    }

    fn rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let palette = *Palette::get(cx);
        let paths = self.dialog.read(cx).paths();
        let row = row_height(&paths);
        range
            .filter_map(|ix| {
                let path = paths.get(ix)?.clone();
                let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
                let (directory, name) = (directory.to_string(), name.to_string());
                Some(
                    div()
                        .id(("abort-merge-file", ix))
                        .a11y(A11y::new(Role::ListItem, path.clone()).position(ix + 1, paths.len()))
                        .h(px(row))
                        .w_full()
                        .px(px(10.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .child(middle_text(name, palette.text))
                        .children(
                            (!directory.is_empty()).then(|| middle_text(directory, palette.text_muted).size(11.5)),
                        )
                        .tooltip(tip(path))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl Render for AbortMergeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let dialog = self.dialog.read(cx);
        let (message, count) = (dialog.message(), dialog.paths().len());
        let row = row_height(&dialog.paths());
        let more = count.saturating_sub(SHOWN);
        self.focus.tab_stop = more > 0;
        let framed = ring_visible(&self.focus, window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().child(a11y::text("message", message)))
            .children((count > 0).then(|| {
                let list = uniform_list(
                    "abort-merge-files",
                    count,
                    cx.processor(|this: &mut Self, range, _, cx| this.rows(range, cx)),
                )
                .size_full()
                .track_scroll(&self.scroll);
                div()
                    .id("abort-merge-list")
                    .a11y(A11y::list("Files with changes that would be lost", count))
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .relative()
                    .w_full()
                    .h(px(count.min(SHOWN) as f32 * row + 2.))
                    .rounded(px(6.))
                    .bg(palette.panel_alt_bg)
                    .border_1()
                    .border_color(if framed { palette.accent } else { palette.panel_alt_bg })
                    .children(framed.then(kit::reveal))
                    .child(kit::probe("abort-merge:list"))
                    .child(list)
                    .children(kit::scrollbar(&self.scroll, &palette))
            }))
            .children((more > 0).then(|| {
                div()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(a11y::text("more", format!("and {more} more")))
            }))
    }
}
