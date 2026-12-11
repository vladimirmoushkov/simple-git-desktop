//! The Commit button at the composer's foot: "Commit to <branch>", the branch trimmed in the middle.
//!
//! TODO(port): `Views/ComposerView.axaml` (`CommitButton`, `CommitPrefix`, `CommitBranch`) and its states from
//! `ComposerViewModel`: `commit_text`, `commit_branch_text`, `can_commit` and `commit_blocked_reason` (the disabled
//! look and its tooltip), `commit_accessible_name`, the files count, and the command it runs. Drawn enabled for now.

use gpui::{IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::kit::middle_text;
use crate::palette::Palette;

pub(super) fn commit_button(branch: &str, palette: &Palette) -> impl IntoElement + use<> {
    let palette = *palette;
    div()
        .id("commit-button")
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(32.))
        .rounded(px(6.))
        .bg(palette.accent)
        .text_color(palette.accent_text)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover({
            let hover = palette.accent_hover;
            move |s| s.bg(hover)
        })
        .px(px(8.))
        .child(div().flex_none().child("Commit to"))
        .child(
            div()
                .ml(px(4.))
                .min_w(px(0.))
                .flex()
                .child(middle_text(branch.to_string(), palette.accent_text).weight(gpui::FontWeight::SEMIBOLD)),
        )
}
