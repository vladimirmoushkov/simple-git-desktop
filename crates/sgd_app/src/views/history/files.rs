//! The rows of the shown commit's files (C#: the `CommitFiles` list in `HistoryView.axaml`): 26 px like a Changes row,
//! without the row action; a rename shows "old → new", trimmed in the middle.

use std::sync::Arc;

use gpui::{Context, Div, ParentElement, Stateful, Styled, div, prelude::*, px};
use sgd_workspace::workflow::FileItem;

use super::HistoryTab;
use crate::kit::{self, middle_text, path_text, tip};
use crate::palette::Palette;
use crate::views::rows::{selection_bar, status_letter};

pub(super) fn commit_file_row(
    view_index: usize,
    row: &Arc<FileItem>,
    selected: bool,
    palette: &Palette,
    cx: &mut Context<HistoryTab>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let rename = row.old_path.as_ref().map(|old| format!("{old} → {}", row.path));
    div()
        .id(("commit-file", view_index))
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| this.select_file(view_index, cx)))
        .tooltip(tip(row.tooltip.clone()))
        .child(kit::probe(format!("file:{view_index}")))
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(4.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .when(selected, |d| d.bg(palette.row_selected))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .when(selected, |d| d.child(selection_bar(&palette)))
                .child(match rename {
                    Some(text) => {
                        div().flex_1().min_w(px(0.)).flex().child(middle_text(text, palette.text)).into_any_element()
                    }
                    None => path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted)
                        .into_any_element(),
                })
                .child(status_letter(row, &palette).ml(px(6.)).mr(px(2.))),
        )
}
