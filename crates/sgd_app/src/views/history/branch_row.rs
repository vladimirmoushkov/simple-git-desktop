//! "History of [branch ▾]": another branch's history, to cherry-pick its commits to the checked-out branch, and the
//! note while another branch is shown. Port of `BranchRow` with `BranchPicker` and `OtherBranchNote` in
//! `Views/HistoryView.axaml`, over `HistoryWorkflow`'s branch choice (the checked-out branch first). Above the search
//! box. The ● mark and the muted rows of commits the checked-out branch already has belong to `commit_list.rs`.

use gpui::{
    Context, Div, Entity, FontWeight, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*, px,
};
use sgd_workspace::commands::{history_commands, repository_commands};
use sgd_workspace::workflow::HistoryBranch;

use super::{HistoryTab, command_stop};
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{DropItem, Dropdown};
use crate::kit::{self, ic, icon_button, middle_text, tip};
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};
use crate::views::title_bar::layout::text_width;

const PICKER_TIP: &str = "Show another branch's history to cherry-pick its commits to the checked-out branch";

/// The drop-down key of a branch: its reference (a local and a remote branch can share a name) and its name.
pub(super) fn branch_key(branch: &HistoryBranch) -> SharedString {
    format!("{}|{}", branch.reference.as_deref().unwrap_or(""), branch.name).into()
}

impl HistoryTab {
    /// The branch row (margin 12, 8, 8, 0): "History of", the picker (230 px at most) and the note.
    pub(super) fn branch_row(
        &self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (items, selected, note) = {
            let history = self.history.read(cx);
            let items: Vec<DropItem> = history
                .branches()
                .iter()
                .map(|branch| {
                    DropItem::new(branch_key(branch), branch.name.clone())
                        .icon(Some(ic::BRANCH))
                        .detail(branch.has_caption().then(|| branch.caption()))
                })
                .collect();
            (items, history.shown_branch().map(branch_key), history.other_branch_note())
        };
        // A branch without a commit is in no list: the box names it all the same.
        let unborn = items.is_empty().then(|| self.history.read(cx).unborn_branch().map(str::to_string)).flatten();
        let (items, selected) = match unborn {
            Some(name) => {
                let item = DropItem::new(name.clone(), name.clone()).detail(Some("no commits yet"));
                (vec![item], Some(name.into()))
            }
            None => (items, selected),
        };
        // A combo box is as wide as the chosen item (C#: auto width, `MaxWidth` 230): the icon, the name and the muted
        // caption, with the box's padding and chevron. The text is measured, not guessed, so the chip hugs its content
        // and "not checked out here" keeps the room the chip does not need.
        let width = selected
            .as_ref()
            .and_then(|key| items.iter().find(|item| &item.key == key))
            .map(|item| {
                let name = text_width(window, &item.label, 13., FontWeight::NORMAL);
                let caption =
                    item.detail.as_ref().map_or(0., |detail| text_width(window, detail, 12., FontWeight::NORMAL));
                picker_width(name, caption)
            })
            .unwrap_or(120.);
        let listed = !items.is_empty() && self.history.read(cx).unborn_branch().is_none();
        self.branch_picker.update(cx, |picker, cx| picker.sync(&items, selected.as_ref(), listed, cx));
        div()
            .flex_none()
            .flex()
            .flex_row()
            // (in a narrow sidebar the note goes under the picker instead of being cut)
            .flex_wrap()
            .gap_x(px(8.))
            .gap_y(px(2.))
            .items_center()
            .ml(px(12.))
            .mt(px(8.))
            .mr(px(8.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(crate::controls::a11y::text("history-of", "History of")),
            )
            .child(picker_frame(&self.branch_picker, width, self.branch_picker.read(cx).is_open()))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .relative()
                    .child(crate::kit::probe("history:other-branch-note"))
                    .children((!note.is_empty()).then(|| crate::controls::a11y::text("other-branch-note", note))),
            )
            .child(command_stop(
                icon_button(
                    "history-compare",
                    ic::BRANCH,
                    14.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .ml_auto()
                .relative()
                .child(crate::kit::probe("history:compare"))
                .bind_command(repository_commands::COMPARE_BRANCHES, cx)
                .a11y(command::command(repository_commands::COMPARE_BRANCHES, cx).a11y()),
                &self.compare_stop,
                repository_commands::COMPARE_BRANCHES,
                window,
                cx,
            ))
    }
}

impl HistoryTab {
    /// "Only src/a.rs" with its cross, under the branch row while the list holds the commits of one file.
    pub(super) fn only_row(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let path = self.history.read(cx).only_file()?.to_string();
        let show_all = command::command(history_commands::SHOW_ALL_COMMITS, cx);
        let cross = icon_button(
            "history-only-clear",
            ic::CLOSE,
            12.,
            20.,
            palette.text_muted,
            palette.row_hover,
            palette.text,
            4.,
        )
        .relative()
        .child(kit::probe("history:only-clear"))
        .bind_command(history_commands::SHOW_ALL_COMMITS, cx)
        .a11y(show_all.a11y());
        Some(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .ml(px(12.))
                .mr(px(8.))
                .mt(px(2.))
                .text_size(px(12.))
                .child(
                    div()
                        .id("history-only")
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .a11y(A11y::status(format!("Only {path}"), LiveSetting::Polite))
                        .tooltip(tip(format!("Only the commits of {path}. Esc shows all commits.")))
                        .child(kit::probe("history:only"))
                        .child(div().flex_none().mr(px(4.)).text_color(palette.text_muted).child("Only"))
                        .child(middle_text(path, palette.text).size(12.).path()),
                )
                .child(command_stop(cross, &self.only_stop, history_commands::SHOW_ALL_COMMITS, window, cx)),
        )
    }
}

/// The widest the picker grows (C#: `MaxWidth`).
const PICKER_MAX: f32 = 230.;

/// The chip's width for a name and a caption `name` and `caption` px wide (0 for none): the box's padding 8 + 10 and
/// border 2, the icon (13, pulled 2 px in) with its 8 px gap, the name, the caption's 8 px gap and the chevron's (the
/// spacer that holds the chevron at the right counts as that gap when there is no caption), and the chevron, 12. Whole
/// pixels rounded up, plus 2 so a fraction cannot trim the name.
pub(super) fn picker_width(name: f32, caption: f32) -> f32 {
    ((67. + name + caption).ceil() + 2.).clamp(96., PICKER_MAX)
}

/// The picker, at most 230 px wide, with its tooltip.
fn picker_frame(picker: &Entity<Dropdown>, width: f32, open: bool) -> impl IntoElement + use<> {
    div()
        .id("branch-picker")
        .w(px(width))
        .max_w(px(PICKER_MAX))
        .min_w(px(0.))
        .relative()
        .child(crate::kit::probe("history:branch-picker"))
        .when(!open, |d| d.tooltip(tip(PICKER_TIP)))
        .child(picker.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chip_hugs_its_content_and_stops_at_230() {
        // "main" with "checked out here": the content and the chevron, not a fixed room.
        let main = picker_width(33., 92.);
        assert!((190.0..=196.0).contains(&main), "{main}");
        // No caption needs less than a caption; a very long name stops at the C# `MaxWidth`.
        assert!(picker_width(115., 0.) < picker_width(115., 92.));
        assert_eq!(picker_width(400., 92.), 230.);
        assert_eq!(picker_width(0., 0.), 96.);
    }
}
