//! The sync split button (C#: `TitleBar.axaml`'s `SyncGroup`): the primary segment with the verb and its counts, and
//! the chevron segment with the menu. The state is the view model's (`SyncViewModel`, from `SyncRules`): the verb is
//! chosen from the status and the remotes, so this file only draws it.
//!
//! - The primary segment has no tooltip: resting the pointer on it (even while it is disabled: the pointer is tracked
//!   on the transparent area around it) or keyboard focus on it opens the commits card (`sync_card.rs`); its name is
//!   the verb and its help text the card in one sentence (`SyncState::summary`).
//! - Down and Alt+Down on either segment open the menu (the split-button convention); a click on the primary segment
//!   dismisses the card and runs the verb's command (`sync.primary`).
//! - The chevron segment is bound to `sync.showMenu`: its tooltip says why it is disabled.

use gpui::{
    Anchor, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement, StatefulInteractiveElement as _,
    Styled, Window, actions, anchored, deferred, div, point, prelude::*, px,
};
use sgd_workspace::commands::repository_commands;
use sgd_workspace::header::SyncState;

use super::TitleBar;
use super::icons::icon_path;
use super::layout::{sync_group_width, text_width};
use super::sync_card::sync_card;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::button::ring_visible;
use crate::kit::{ic, icon, probe, tip};
use crate::palette::Palette;
use crate::views::command;
use crate::views::rows::chrome_ring;

actions!(sg_sync_button, [OpenSyncMenu]);

/// Down and Alt+Down on a segment open the menu (the split-button convention). Bound in the segment's own context, which
/// wins over the window's binding of Down (the lists' next row).
pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("down", OpenSyncMenu, Some("SgSyncButton")),
        gpui::KeyBinding::new("alt-down", OpenSyncMenu, Some("SgSyncButton")),
    ]);
}

/// What the title bar knows of the sync group when it lays the row out.
pub(super) struct SyncLayout {
    pub state: SyncState,
    /// The group's width, margin excluded.
    pub width: f32,
}

pub(super) fn sync_layout(state: SyncState, window: &Window) -> SyncLayout {
    let label = text_width(window, &state.label, 13., FontWeight::SEMIBOLD);
    let counts = text_width(window, &state.counts, 13., FontWeight::NORMAL);
    let width = sync_group_width(label, counts);
    SyncLayout { state, width }
}

impl TitleBar {
    /// The sync split button with its menu and card. `group_right` is the window x of the group's right edge.
    pub(super) fn render_sync(
        &mut self,
        sync: &SyncLayout,
        group_right: f32,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = &sync.state;
        let (bg, hover, fg) = (palette.sync_bg, palette.sync_hover, palette.sync_text);
        let primary = command::command(repository_commands::SYNC_PRIMARY, cx);
        let menu_command = command::command(repository_commands::SHOW_SYNC_MENU, cx);
        let card_model = self.title.read(cx).sync_card().clone();
        let counts = state.counts.clone();
        let (primary_bg, primary_fg, primary_hover) = if primary.enabled {
            (bg, fg, hover)
        } else {
            (palette.selector_bg, palette.selector_muted, palette.selector_bg)
        };
        let (menu_bg, menu_fg, menu_hover) = if menu_command.enabled {
            (bg, fg, hover)
        } else {
            (palette.selector_bg, palette.selector_muted, palette.selector_bg)
        };
        let menu_open = self.sync_menu.read(cx).is_open();
        let hover_model = card_model.clone();
        let click_model = card_model.clone();
        let focus_primary = self.primary_focus.clone();
        let focus_menu = self.menu_focus.clone();
        let verb_icon = icon_path(state.icon).unwrap_or(ic::FETCH);
        let label = state.label.clone();
        let summary = state.summary.clone();

        // The menu and the card hang from a zero-size marker at the group's right edge, so their right edges align
        // with it whatever the group's width.
        let popups = div().relative().flex_none().w(px(0.)).h(px(0.)).child(self.sync_menu.clone()).children(
            sync_card(&card_model, group_right, window, cx).map(|card| {
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(card),
                )
                .with_priority(1)
            }),
        );

        div()
            .id("sync-group")
            .relative()
            .flex_none()
            .mr(px(6.))
            .flex()
            .flex_row()
            .child(probe("sync:group"))
            .child(
                // The area around the segment (the card also opens while the segment is disabled).
                div().id("sync-primary-area").flex().child(
                    div()
                        .id("sync-primary")
                        .relative()
                        .when(ring_visible(&focus_primary, window, cx), |d| {
                            d.child(chrome_ring("sync:primary:ring", 2., palette))
                        })
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .key_context("SgSyncButton")
                        .track_focus(&focus_primary)
                        // The pointer is tracked on the segment itself (it occludes whatever is behind it).
                        .on_hover(move |hovered, _, cx| {
                            hover_model.update(cx, |card, cx| {
                                if *hovered {
                                    card.pointer_entered_button(cx);
                                } else {
                                    card.pointer_exited_button(cx);
                                }
                            })
                        })
                        .a11y({
                            let spec = A11y::button(label.clone()).help(summary).disabled(!primary.enabled);
                            match &primary.gesture {
                                Some(gesture) => spec.shortcut(gesture.clone()),
                                None => spec,
                            }
                        })
                        .occlude()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded_l(px(6.))
                        .bg(primary_bg)
                        .text_color(primary_fg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(primary.enabled, |d| d.cursor_pointer().hover(move |s| s.bg(primary_hover)))
                        .on_action(cx.listener(|this, _: &OpenSyncMenu, window, cx| this.open_sync_menu(window, cx)))
                        .on_click(move |_, window, cx| {
                            click_model.update(cx, |card, cx| card.dismiss(cx));
                            command::execute(repository_commands::SYNC_PRIMARY, window, cx);
                        })
                        .child(probe("sync:primary"))
                        .child(icon(verb_icon, 15., primary_fg))
                        .child(label)
                        .when(!counts.is_empty(), |d| d.child(div().font_weight(FontWeight::NORMAL).child(counts))),
                ),
            )
            .child(
                div()
                    .id("sync-menu-button")
                    .relative()
                    .when(ring_visible(&focus_menu, window, cx), |d| {
                        d.child(chrome_ring("sync:menu-button:ring", 2., palette))
                    })
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .key_context("SgSyncButton")
                    .track_focus(&focus_menu)
                    .a11y({
                        let spec =
                            A11y::button("Sync options").help(menu_command.description.clone()).expanded(menu_open);
                        let spec = match &menu_command.gesture {
                            Some(gesture) => spec.shortcut(gesture.clone()),
                            None => spec,
                        };
                        spec.disabled(!menu_command.enabled)
                    })
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .ml(px(1.))
                    .w(px(26.))
                    .h(px(30.))
                    .rounded_r(px(6.))
                    .bg(if menu_open { menu_hover } else { menu_bg })
                    .text_color(menu_fg)
                    .when(menu_command.enabled, |d| d.cursor_pointer().hover(move |s| s.bg(menu_hover)))
                    .when(!menu_open, |d| d.tooltip(tip(menu_command.tooltip.clone())))
                    .on_action(cx.listener(|this, _: &OpenSyncMenu, window, cx| this.open_sync_menu(window, cx)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if command::command(repository_commands::SHOW_SYNC_MENU, cx).enabled {
                            this.toggle_sync_menu(window, cx);
                        }
                    }))
                    .child(probe("sync:menu-button"))
                    .child(super::icons::chevron("sync-chevron", menu_open, menu_fg, cx)),
            )
            .child(popups)
    }
}
