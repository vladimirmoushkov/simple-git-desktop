//! "History of [branch ▾]": another branch's history, to cherry-pick its commits to the checked-out branch, and the
//! note while another branch is shown. Port of `BranchRow` with `BranchPicker` and `OtherBranchNote` in
//! `Views/HistoryView.axaml`, over `HistoryWorkflow`'s branch choice (the checked-out branch first). Above the search
//! box. The ● mark and the muted rows of commits the checked-out branch already has belong to `commit_list.rs`.

use gpui::{Context, Entity, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};
use sgd_workspace::workflow::HistoryBranch;

use super::HistoryTab;
use crate::controls::{DropItem, Dropdown};
use crate::kit::{ic, tip};
use crate::palette::Palette;

const PICKER_TIP: &str = "Show another branch's history to cherry-pick its commits to the checked-out branch";

/// The drop-down key of a branch: its reference (a local and a remote branch can share a name) and its name.
pub(super) fn branch_key(branch: &HistoryBranch) -> SharedString {
    format!("{}|{}", branch.reference.as_deref().unwrap_or(""), branch.name).into()
}

impl HistoryTab {
    /// The branch row (margin 12, 8, 8, 0): "History of", the picker (230 px at most) and the note.
    pub(super) fn branch_row(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
        // A combo box is as wide as the chosen item (C#: auto width, `MaxWidth` 230): the icon, the name and the muted
        // caption, with the box's padding and chevron. About 7 px a character of the 13 px name, 6 of the 12 px caption.
        let width = selected
            .as_ref()
            .and_then(|key| items.iter().find(|item| &item.key == key))
            .map(|item| {
                let name = item.label.chars().count() as f32 * 7.;
                let caption = item.detail.as_ref().map_or(0., |detail| 8. + detail.chars().count() as f32 * 6.2);
                // Padding, icon, the gaps, the spacer, the chevron and the border.
                (8. + 13. + 8. + name + caption + 8. + 8. + 12. + 10. + 2.).clamp(96., 230.)
            })
            .unwrap_or(120.);
        self.branch_picker.update(cx, |picker, cx| picker.sync(&items, selected.as_ref(), !items.is_empty(), cx));
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .ml(px(12.))
            .mt(px(8.))
            .mr(px(8.))
            .child(
                div()
                    .flex_none()
                    .mr(px(8.))
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(crate::controls::a11y::text("history-of", "History of")),
            )
            .child(picker_frame(&self.branch_picker, width, self.branch_picker.read(cx).is_open()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .ml(px(8.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .children((!note.is_empty()).then(|| crate::controls::a11y::text("other-branch-note", note))),
            )
    }
}

/// The picker, at most 230 px wide, with its tooltip.
fn picker_frame(picker: &Entity<Dropdown>, width: f32, open: bool) -> impl IntoElement + use<> {
    div()
        .id("branch-picker")
        .w(px(width))
        .max_w(px(230.))
        .min_w(px(0.))
        .when(!open, |d| d.tooltip(tip(PICKER_TIP)))
        .child(picker.clone())
}
