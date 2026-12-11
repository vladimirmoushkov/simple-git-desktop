//! The commit list's rows (C#: the `Commits` list's item template in `HistoryView.axaml`, 46 px): the subject with the
//! not-pushed arrow, then the short ID, the author and the age; and the pager's buttons under the list.

use std::sync::Arc;

use gpui::{App, Context, Div, ParentElement, Stateful, Styled, div, prelude::*, px};

use super::HistoryTab;
use crate::assets::MONO_FONT;
use crate::kit::{self, ic, icon, icon_button, tip};
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};
use crate::views::rows::selection_bar;

/// A pager button (newer or older commits), bound to its command: muted while the command cannot execute.
pub(super) fn pager_button(
    id: &'static str,
    path: &'static str,
    command_id: &'static str,
    palette: &Palette,
    cx: &App,
) -> Stateful<Div> {
    let enabled = command::command(command_id, cx).enabled;
    let color = if enabled { palette.text_muted } else { palette.text_disabled };
    let button =
        icon_button(id, path, 14., 22., color, palette.row_hover, palette.text, 4.).bind_command(command_id, cx);
    if enabled { button } else { button.cursor_default() }
}

impl HistoryTab {
    pub(super) fn render_commit_row(
        &self,
        view_index: usize,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let history = self.history.read(cx);
        let row = history.commits().get(view_index)?.clone();
        let selected = history.selected_commits().iter().any(|item| Arc::ptr_eq(item, &row));
        let unpushed = row.is_unpushed();
        let palette = *palette;
        let hover = palette.row_hover;
        Some(
            div()
                .id(("commit", view_index))
                .w_full()
                .h(px(46.))
                .py(px(1.))
                .px(px(4.))
                .cursor_pointer()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.select_commit(view_index, cx)),
                )
                .tooltip(tip(row.tooltip.clone()))
                .child(kit::probe(format!("commit:{view_index}")))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(4.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .when(selected, |d| d.bg(palette.row_selected))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .when(selected, |d| d.child(selection_bar(&palette)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .when(unpushed, |d| d.child(icon(ic::ARROW_UP, 12., palette.accent).mr(px(6.))))
                                        .child(div().min_w(px(0.)).truncate().child(row.subject.clone())),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .min_w(px(0.))
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(div().flex_none().font_family(MONO_FONT).child(row.short_id.clone()))
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .max_w(px(180.))
                                                .truncate()
                                                .whitespace_nowrap()
                                                .child(format!("  ·  {}  ·  ", row.author)),
                                        )
                                        .child(div().flex_none().child(row.relative_date.clone())),
                                ),
                        ),
                ),
        )
    }
}
