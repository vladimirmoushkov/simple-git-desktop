//! The selection bar under the commit list while two or more commits are selected: Squash (or Cherry-pick on another
//! branch's history) and Clear the selection. Port of `SquashBar` in `Views/HistoryView.axaml`. The button explains in
//! its tooltip why a squash or cherry-pick is not possible (the command's disabled reason).

use gpui::{Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px};
use sgd_workspace::commands::{cherry_pick_commands, history_commands};
use sgd_workspace::workflow::HistoryWorkflow;

use super::HistoryTab;
use crate::comparison::icons;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::{Button, ButtonKind, focus_stop};
use crate::dialogs::command_button;
use crate::kit::{ic, icon_button, tip};
use crate::palette::Palette;

impl HistoryTab {
    /// The bar, under the commit list; nothing while fewer than two commits are selected.
    pub(super) fn selection_bar(
        &self,
        history: &HistoryWorkflow,
        palette: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !history.show_squash_bar() {
            return None;
        }
        let palette = *palette;
        let (command_id, glyph, label) = if history.is_other_branch() {
            (cherry_pick_commands::START, icons::COMMIT, history.cherry_pick_short_label())
        } else {
            (history_commands::SQUASH_COMMITS, icons::SQUASH, history.squash_label())
        };
        let button: Button = command_button(("selection-action", 0usize), command_id, &label, cx)
            .kind(ButtonKind::Primary)
            .focus(&self.selection_stops[0])
            .content(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(icons::icon(glyph, enabled_text(command_id, &palette, cx), 14.))
                    .child(div().flex_none().child(label.clone())),
            )
            .accessible_name(label);
        Some(
            div()
                .id("selection-bar")
                .a11y(A11y::group("Selection"))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .pl(px(12.))
                .pr(px(6.))
                .py(px(6.))
                .bg(palette.panel_alt_bg)
                .border_t_1()
                .border_color(palette.line)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(crate::controls::a11y::text("selection-text", history.selection_text())),
                )
                .child(button)
                .child({
                    let clear = icon_button(
                        "clear-selection",
                        ic::CLOSE,
                        12.,
                        22.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        4.,
                    )
                    .ml(px(4.))
                    .relative()
                    .child(crate::kit::probe("selection:clear"))
                    .a11y(A11y::button("Clear the selection"))
                    .tooltip(tip("Clear the selection"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)));
                    // By the keyboard the bar goes with the control that had it: the list takes the keyboard back.
                    let (tab, list) = (cx.entity().downgrade(), self.focus.clone());
                    let press = move |window: &mut Window, cx: &mut gpui::App| {
                        window.focus(&list, cx);
                        tab.update(cx, |this, cx| this.clear_selection(cx)).ok();
                    };
                    focus_stop(clear, &self.selection_stops[1], true, press, window, cx)
                }),
        )
    }

    /// Clear the selection: only the commit shown stays selected.
    pub(super) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let Some(shown) = self.history.read(cx).selected_commit().cloned() else { return };
        self.suppress_scroll = true;
        self.history.update(cx, |history, cx| history.set_selection(vec![shown.clone()], Some(shown), cx));
    }
}

/// The glyph's colour on the primary button: its text colour while the command can run, the disabled one otherwise.
fn enabled_text(command_id: &'static str, palette: &Palette, cx: &gpui::App) -> gpui::Hsla {
    if crate::views::command::command(command_id, cx).enabled { palette.accent_text } else { palette.text_disabled }
}
