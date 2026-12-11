//! The sync split button (C#: `TitleBar.axaml`'s `SyncGroup`): the primary segment with the verb and its counts, and
//! the chevron segment with the Fetch/Pull/Push menu. The commits card (`SyncCard.axaml`) is `sync_card.rs`.

use gpui::{Anchor, Context, IntoElement, ParentElement, Styled, anchored, deferred, div, point, prelude::*, px};

use super::TitleBar;
use crate::kit::{ic, icon, tip};
use crate::palette::Palette;

/// What the primary segment of the sync button says (`Header/SyncRules.cs`, without the remotes the proof of
/// concept does not read: a branch with an upstream has a remote).
pub(super) struct SyncView {
    label: &'static str,
    icon: &'static str,
    counts: String,
    tooltip: String,
}

pub(super) fn sync_view(status: &sgd_core::RepositoryStatus) -> SyncView {
    let has_upstream = status.upstream.is_some();
    let diverged = status.ahead > 0 && status.behind > 0;
    let counts = match (status.ahead, status.behind) {
        _ if status.operation.is_some() => String::new(),
        (a, b) if a > 0 && b > 0 => format!("↑{a} ↓{b}"),
        (a, _) if a > 0 => format!("↑{a}"),
        (_, b) if b > 0 => format!("↓{b}"),
        _ => String::new(),
    };
    let upstream = status.upstream.clone().unwrap_or_default();
    let (label, icon, tooltip) = if status.operation.is_some() || diverged {
        ("Resolve", ic::TERMINAL, "Resolve it in a terminal".to_string())
    } else if has_upstream && status.ahead > 0 {
        (
            "Push",
            ic::PUSH,
            format!("Push {} commit{} to {upstream}", status.ahead, if status.ahead == 1 { "" } else { "s" }),
        )
    } else if has_upstream && status.behind > 0 {
        ("Pull", ic::PULL, "Fetch and fast-forward this branch".to_string())
    } else if !has_upstream && status.branch.is_some() && status.head.is_some() {
        (
            "Publish",
            "icons/cloud-upload.svg",
            format!("Publish {} to a remote and track it", status.branch.clone().unwrap_or_default()),
        )
    } else {
        ("Fetch", ic::FETCH, "Fetch from the branch's remote".to_string())
    };
    SyncView { label, icon, counts, tooltip }
}

impl TitleBar {
    /// The sync split button: the verb with its counts, and the chevron segment with the Fetch/Pull/Push menu.
    pub(super) fn render_sync(
        &mut self,
        sync: &SyncView,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (bg, hover, fg) = (palette.sync_bg, palette.sync_hover, palette.sync_text);
        let menu_open = self.sync_menu;
        let menu =
            menu_open.then(|| {
                let p = *palette;
                let rows = [
                    (ic::FETCH, "Fetch", "Fetch from the branch's remote"),
                    (ic::PULL, "Pull", "Fetch and fast-forward this branch"),
                    (ic::PUSH, "Push", "Push the commits to the upstream branch"),
                ];
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(
                            div()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_sync_menu(cx)))
                                .w(px(300.))
                                .p(px(4.))
                                .rounded(px(8.))
                                .bg(p.raised_bg)
                                .border_1()
                                .border_color(p.popup_line)
                                .shadow_lg()
                                .text_color(p.text)
                                .text_size(px(13.))
                                .children(rows.into_iter().enumerate().map(|(n, (path, label, description))| {
                                    div()
                                        .id(("sync-item", n))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(10.))
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(p.row_hover))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_sync_menu(cx)))
                                        .child(icon(path, 15., p.text_muted))
                                        .child(div().flex().flex_col().child(div().child(label)).child(
                                            div().text_size(px(11.)).text_color(p.text_muted).child(description),
                                        ))
                                })),
                        ),
                )
                .with_priority(1)
            });
        let counts = sync.counts.clone();
        div()
            .relative()
            .flex_none()
            .mr(px(6.))
            .flex()
            .flex_row()
            .child(
                div()
                    .id("sync-primary")
                    .occlude()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded_l(px(6.))
                    .bg(bg)
                    .text_color(fg)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(tip(sync.tooltip.clone()))
                    .child(icon(sync.icon, 15., fg))
                    .child(sync.label)
                    .when(!counts.is_empty(), |d| d.child(div().font_weight(gpui::FontWeight::NORMAL).child(counts))),
            )
            .child(
                div()
                    .id("sync-menu-button")
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .ml(px(1.))
                    .w(px(26.))
                    .h(px(30.))
                    .rounded_r(px(6.))
                    .bg(bg)
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(tip("Sync options"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sync_menu(cx)))
                    .child(icon(ic::CHEVRON_DOWN, 14., fg)),
            )
            .children(menu)
            .children(super::sync_card::sync_card(cx))
    }
}
