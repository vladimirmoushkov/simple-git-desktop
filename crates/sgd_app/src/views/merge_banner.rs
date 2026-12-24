//! The band of a merge in progress: the same amber band as the stopped cherry-pick's, with its Abort….
//! Shown while the open checkout has a merge to abort. The C# edition has no Abort of a merge.

use gpui::InteractiveElement as _;
use gpui::{Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Subscription, Window, div, px};
use sgd_workspace::commands::merge_commands;
use sgd_workspace::workflow::{MergeActions, WorkspaceController};

use crate::controls::ButtonKind;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::kit::{ic, icon};
use crate::palette::Palette;
use crate::views::command;
use crate::views::redraw_on;
use crate::views::sidebar_pane::{command_button, probed, text_node};

const HEADLINE: &str = "Merge in progress";
const RESOLVE_STEPS: &str = "Resolve any conflicts, then commit.";
const COMMIT_STEPS: &str = "Commit to finish the merge.";

/// An entity the window shows between the status row and the body, uncached.
pub struct MergeBannerView {
    workspace: Entity<WorkspaceController>,
    abort: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MergeBannerView {
    pub fn new(workspace: Entity<WorkspaceController>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![redraw_on(&workspace, cx)];
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        MergeBannerView { workspace, abort: cx.focus_handle().tab_stop(true), _subscriptions: subscriptions }
    }
}

impl Render for MergeBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !MergeActions::is_merging(self.workspace.read(cx)) {
            // An empty div takes no room in the window's column.
            return div().into_any_element();
        }
        let conflicted = self.workspace.read(cx).session().is_some_and(|session| session.status.may_have_conflicts());
        let steps = if conflicted { RESOLVE_STEPS } else { COMMIT_STEPS };
        let palette = *Palette::get(cx);
        let abort =
            command_button("merge-abort", merge_commands::ABORT, "Abort…", ButtonKind::Danger, cx).focus(&self.abort);
        div()
            .id("merge-band")
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(palette.warning_line)
            .bg(palette.warning_soft)
            .text_color(palette.text)
            .flex()
            .flex_row()
            .items_center()
            .child(div().flex_none().mr(px(10.)).child(icon(ic::WARNING, 16., palette.warning)))
            .child(
                div()
                    .id("merge-headline")
                    .a11y(A11y::status(HEADLINE, LiveSetting::Polite))
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x(px(8.))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(HEADLINE))
                    .child(div().text_color(palette.text_muted).child(text_node("merge-steps", steps))),
            )
            .child(div().flex_none().ml(px(12.)).child(probed("merge:abort", abort)))
            .into_any_element()
    }
}

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
