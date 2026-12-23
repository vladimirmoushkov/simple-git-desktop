//! History's search box: commit ID or words from the message; Enter searches, Esc clears. Port of `SearchBox`, the
//! Clear search button inside it and `MarksLegend` in `Views/HistoryView.axaml`. The text box and its events are
//! `HistoryTab`'s (`search`).

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, Window,
    div, px,
};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::HistoryWorkflow;

use crate::controls::a11y::AccessibleExt as _;
use crate::kit::{ic, icon_button, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, field_frame};
use crate::views::command::{self, BindCommand as _};

const SEARCH_TIP: &str = "Commit ID or words from the message. Enter searches, Esc clears.";

/// The search box over the commit list (margin 8, 8, 8, 6): the field with its search icon and, while there is text,
/// the Clear search button at its right.
pub(super) fn search_box(
    input: &Entity<TextInput>,
    history: &HistoryWorkflow,
    palette: &Palette,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let clear = history.has_search_text().then(|| {
        let view = command::command(history_commands::CLEAR_SEARCH, cx);
        icon_button("clear-search", ic::CLOSE, 12., 20., palette.text_muted, palette.row_hover, palette.text, 4.)
            .bind_command(history_commands::CLEAR_SEARCH, cx)
            .a11y(view.a11y())
    });
    div().flex_none().mx(px(8.)).mt(px(8.)).mb(px(6.)).child(
        field_frame(input, Some(ic::SEARCH), window, cx)
            .id("history-search-box")
            // C#: the text starts 32 px in (icon margin 8, 14 px icon, then the TextBox's own padding).
            .gap(px(8.))
            .tooltip(tip(SEARCH_TIP))
            .children(clear)
            .mr(px(0.))
            .pr(px(4.)),
    )
}

/// The legend while another branch with marked commits is shown: "● marks commits that feature/x does not have" (margin 13, 0, 8, 6).
pub(super) fn marks_legend(history: &HistoryWorkflow, palette: &Palette) -> Option<impl IntoElement + use<>> {
    if !history.has_marks() {
        return None;
    }
    let note = history.marks_note();
    Some(
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .ml(px(13.))
            .mr(px(8.))
            .mb(px(6.))
            .child(super::commit_list::missing_dot(palette).mr(px(7.)))
            .child(
                div()
                    .id("marks-legend")
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .tooltip(tip(
                        "Commits the checked-out branch already has, also as an earlier cherry-pick, are muted",
                    ))
                    .child(crate::controls::a11y::text("marks-note", note)),
            ),
    )
}
