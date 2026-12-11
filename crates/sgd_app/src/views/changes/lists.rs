//! The two Changes lists, Unstaged and Staged: a header with the count, Stage all (Unstage all) and the More menu,
//! then the rows. Port of `Views/ChangesView.axaml`. A row (26 px): the file name, the muted folder, a submodule's
//! tag, the row action on hover or selection, the coloured status letter.

use std::ops::Range;
use std::sync::Arc;

use gpui::{Context, Div, ParentElement, Stateful, Styled, div, prelude::*, px, uniform_list};
use sgd_workspace::workflow::{ChangeSection, FileItem};

use super::ChangesTab;
use crate::kit::{self, badge, ic, icon_button, path_text, tip};
use crate::palette::Palette;
use crate::views::rows::{selection_bar, status_letter};

impl ChangesTab {
    pub(super) fn render_section(&mut self, section: ChangeSection, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let palette = *palette;
        let (title, rows, add_icon, add_tip, id) = match section {
            ChangeSection::Unstaged => {
                ("Unstaged", self.changes.read(cx).unstaged().clone(), ic::PLUS, "Stage all changes", "unstaged")
            }
            ChangeSection::Staged => {
                ("Staged", self.changes.read(cx).staged().clone(), ic::MINUS, "Unstage all changes", "staged")
            }
        };
        let count = rows.len();
        let handle = self.scroll_handle(section).clone();
        let header = div()
            .flex_none()
            .h(px(28.))
            .mx(px(6.))
            .ml(px(12.))
            .when(section == ChangeSection::Unstaged, |d| d.mt(px(4.)))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_muted)
                    .child(title),
            )
            .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
            .child(div().flex_1())
            .child(
                icon_button(
                    (if section == ChangeSection::Unstaged { "stage-all" } else { "unstage-all" }, 0usize),
                    add_icon,
                    14.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .tooltip(tip(add_tip)),
            )
            .child(
                icon_button(
                    (if section == ChangeSection::Unstaged { "more-unstaged" } else { "more-staged" }, 0usize),
                    ic::MORE,
                    14.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .tooltip(tip("More")),
            );
        let list = uniform_list(
            id,
            count,
            cx.processor(move |this: &mut ChangesTab, range: Range<usize>, _window, cx| {
                let changes = this.changes.read(cx);
                let rows = changes.list_of(section).clone();
                let selection = changes.selection().clone();
                let palette = *Palette::get(cx);
                range
                    .filter_map(|ix| {
                        let row = rows.get(ix)?;
                        let selected = selection.section() == section && selection.contains(row);
                        Some(file_row(section, ix, row, selected, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&handle);
        let bar = kit::scrollbar(&handle, &palette);
        let mut container = div()
            .flex()
            .flex_col()
            .min_h(px(0.))
            .child(header)
            .child(div().relative().flex_1().min_h(px(0.)).overflow_hidden().child(list).children(bar));
        container.style().flex_basis = Some(gpui::relative(0.).into());
        container.style().flex_grow = Some(1.);
        // A section is only as tall as its rows (plus the header) until both sections compete for the space.
        let content = 28.0 + 26.0 * count as f32 + if section == ChangeSection::Unstaged { 4.0 } else { 0.0 };
        container.style().max_size.height = Some(px(content + 1.).into());
        container
    }
}

/// A Changes row (`ChangesView.axaml`, 26 px): file name, muted folder, the row action on hover or selection, the
/// coloured status letter.
fn file_row(
    section: ChangeSection,
    ix: usize,
    row: &Arc<FileItem>,
    selected: bool,
    palette: &Palette,
    cx: &mut Context<ChangesTab>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let id_name = if section == ChangeSection::Unstaged { "unstaged-row" } else { "staged-row" };
    div()
        .id((id_name, ix))
        .group("file-row")
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| this.select_file(section, ix, cx)))
        .tooltip(tip(row.tooltip.clone()))
        .child(kit::probe(format!("{}:{ix}", if section == ChangeSection::Unstaged { "unstaged" } else { "staged" })))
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
                .child(path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted))
                .when_some(row.submodule_tag.clone(), |d, tag| d.child(div().ml(px(6.)).child(kit::tag(tag, &palette))))
                .child(
                    div()
                        .ml(px(4.))
                        .invisible()
                        .when(selected, |d| d.visible())
                        .group_hover("file-row", |d| d.visible())
                        .child(icon_button(
                            "row-action",
                            if row.staged { ic::MINUS } else { ic::PLUS },
                            14.,
                            22.,
                            palette.text_muted,
                            palette.row_selected_inactive,
                            palette.text,
                            4.,
                        )),
                )
                .child(status_letter(row, &palette).ml(px(4.)).mr(px(2.))),
        )
}
