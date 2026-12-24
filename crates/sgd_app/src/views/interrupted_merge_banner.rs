//! The band of a merge that was interrupted before it was recorded as in progress: what is known of it, and what can be
//! done. Shown under the other bands, over `InterruptedMergeBanner` (`shell.interrupted_merge()`). The C# edition has
//! none.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Subscription, Window, div, prelude::*, px,
};
use sgd_core::InterruptedMergeState;
use sgd_workspace::workflow::{InterruptedMergeAction, InterruptedMergeBanner, interrupted_merge_text};

use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{Button, ButtonKind};
use crate::kit::{ic, icon, probe, tip};
use crate::palette::Palette;
use crate::views::redraw_on;
use crate::views::sidebar_pane::probed;

/// An entity the window shows between the status row and the body, uncached.
pub struct InterruptedMergeBannerView {
    banner: Entity<InterruptedMergeBanner>,
    /// The buttons, left to right, each a tab stop.
    stops: [FocusHandle; 2],
    _subscriptions: Vec<Subscription>,
}

impl InterruptedMergeBannerView {
    pub fn new(banner: Entity<InterruptedMergeBanner>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&banner, cx)];
        let stops = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        InterruptedMergeBannerView { banner, stops, _subscriptions: subscriptions }
    }
}

impl Render for InterruptedMergeBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.banner.read(cx);
        let Some(merge) = banner.merge() else {
            // An empty div takes no room in the window's column.
            return div().into_any_element();
        };
        let palette = *Palette::get(cx);
        let text = interrupted_merge_text(merge);
        // The files the text only counts.
        let files = match &merge.state {
            InterruptedMergeState::NothingToRestore { files } if files.len() > 1 => Some(file_list(files)),
            _ => None,
        };
        // Nothing is offered first of a merge that may still be running elsewhere.
        let first_is_primary = merge.elsewhere.is_none()
            && matches!(merge.state, InterruptedMergeState::Restorable | InterruptedMergeState::CommittedAlone { .. });
        let buttons: Vec<Button> = InterruptedMergeAction::of(&merge.state)
            .iter()
            .enumerate()
            .map(|(ix, &action)| {
                let blocked = banner.blocked(action, cx);
                let entity = self.banner.clone();
                let kind = if ix == 0 && first_is_primary { ButtonKind::Primary } else { ButtonKind::Secondary };
                let mut button = Button::new(id(action), action.text())
                    .kind(kind)
                    .enabled(blocked.is_none())
                    .focus(&self.stops[ix])
                    .on_press(move |_, cx| entity.update(cx, |banner, cx| banner.press(action, cx).detach()));
                if let Some(reason) = blocked {
                    button = button.tooltip(reason);
                }
                button
            })
            .collect();
        let actions = InterruptedMergeAction::of(&merge.state);
        div()
            .id("interrupted-merge-band")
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
                div().relative().flex_1().min_w(px(0.)).child(probe("interrupted-merge:text")).child(
                    div()
                        .id("interrupted-merge-text")
                        .a11y(A11y::status(
                            match &files {
                                Some(files) => format!("{text} {files}"),
                                None => text.clone(),
                            },
                            LiveSetting::Polite,
                        ))
                        .child(text)
                        .when_some(files, |d, files| d.tooltip(tip(files))),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .ml(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .children(buttons.into_iter().zip(actions).map(|(button, &action)| probed(id(action), button))),
            )
            .into_any_element()
    }
}

fn file_list(files: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut list = files.iter().take(SHOWN).cloned().collect::<Vec<_>>().join("\n");
    if files.len() > SHOWN {
        list.push_str("\n…");
    }
    list
}

fn id(action: InterruptedMergeAction) -> &'static str {
    match action {
        InterruptedMergeAction::Continue => "interrupted-merge:continue",
        InterruptedMergeAction::Forget => "interrupted-merge:forget",
        InterruptedMergeAction::MergeAgain => "interrupted-merge:merge-again",
        InterruptedMergeAction::Dismiss => "interrupted-merge:dismiss",
    }
}

#[cfg(any(test, feature = "selfcheck"))]
mod tests;
