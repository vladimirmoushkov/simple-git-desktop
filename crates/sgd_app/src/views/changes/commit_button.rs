//! The Commit button at the composer's foot: "Commit to <branch>" across the whole row, 32 px, the branch trimmed in
//! the middle only when it is longer than the row. Port of `ComposerView.axaml`'s `CommitButton` (`CommitPrefix`,
//! `CommitBranch`) bound to `changes.commit`.
//!
//! States come from `ComposerViewModel`: the text (`commit_access_prefix` without its access-key underscore and
//! `commit_branch_text`), `can_commit` (the disabled look) and the tooltip, which is the command's: its description with
//! the shortcut while it can run, otherwise why it cannot (`commit_blocked_reason`). The accessible name is
//! `commit_accessible_name` ("Commit 4 files to feature/x").

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, div, prelude::*, px,
};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::shell::ComposerViewModel;

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{live_tip, middle_text};
use crate::palette::Palette;
use crate::views::command::{command, execute};

pub(super) fn commit_button(
    composer: &Entity<ComposerViewModel>,
    palette: &Palette,
    cx: &App,
) -> impl IntoElement + use<> {
    let palette = *palette;
    let (prefix, branch, name) = {
        let composer = composer.read(cx);
        (
            composer.commit_access_prefix(cx).replace('_', ""),
            composer.commit_branch_text(cx),
            composer.commit_accessible_name(cx),
        )
    };
    let commit = command(changes_commands::COMMIT, cx);
    let enabled = commit.enabled;
    let (bg, hover, fg) = if enabled {
        (palette.accent, palette.accent_hover, palette.accent_text)
    } else {
        (palette.panel_alt_bg, palette.panel_alt_bg, palette.text_disabled)
    };
    let mut spec = A11y::button(name).disabled(!enabled).help(commit.description.clone());
    if let Some(gesture) = commit.gesture.clone() {
        spec = spec.shortcut(gesture);
    }
    div()
        .id("commit-button")
        .a11y(spec)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(32.))
        // the line height of `middle_text` for this size, so that the prefix and the branch sit on one line
        .line_height(px(17.))
        .flex_none()
        .rounded(px(6.))
        .bg(bg)
        .text_color(fg)
        .when(enabled, |d| {
            d.font_weight(gpui::FontWeight::SEMIBOLD).cursor_pointer().hover(move |s| s.bg(hover)).active({
                let pressed = palette.accent_pressed;
                move |s| s.bg(pressed)
            })
        })
        .px(px(8.))
        // (after the click it can't run any more, and the pointer is still there)
        .tooltip(live_tip(|cx| command(changes_commands::COMMIT, cx).tooltip))
        .on_click(|_, window, cx| {
            execute(changes_commands::COMMIT, window, cx);
        })
        .child(div().flex_none().relative().child(crate::kit::probe("commit:prefix")).child(prefix))
        .when(!branch.is_empty(), |d| {
            d.child(div().ml(px(4.)).min_w(px(0.)).flex().relative().child(crate::kit::probe("commit:branch")).child(
                middle_text(branch, fg).weight(if enabled {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                }),
            ))
        })
}
