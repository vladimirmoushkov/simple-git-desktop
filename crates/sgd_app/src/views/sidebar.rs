//! The sidebar's tab strip, 36 px: Changes (with the count of changes) and History, and the refresh button. Port of the
//! top row of `Views/Sidebar.axaml`; the tabs' contents are the cached areas `changes::ChangesTab` and
//! `history::HistoryTab`, which the window composes under it (C#: the panes of the sidebar's `Panel`).
//!
//! A component: the window draws it in every frame (it is small, and the tab and the count come from the
//! controller, which the window reads anyway). The tabs and the refresh button are commands.

use gpui::{App, IntoElement, ParentElement, RenderOnce, Styled, Window, div, prelude::*, px};
use sgd_workspace::commands::workspace_commands;

use crate::kit::{badge, hline, ic, icon_button, probe};
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};

/// The sidebar's tab (C#: `WorkspaceView`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Changes,
    History,
}

impl From<sgd_workspace::workflow::WorkspaceView> for Tab {
    fn from(view: sgd_workspace::workflow::WorkspaceView) -> Tab {
        match view {
            sgd_workspace::workflow::WorkspaceView::Changes => Tab::Changes,
            sgd_workspace::workflow::WorkspaceView::History => Tab::History,
        }
    }
}

/// The tab strip: `current` is the shown tab, `changes_count` the badge (none without a checkout).
#[derive(IntoElement)]
pub struct SidebarTabs {
    pub current: Tab,
    pub changes_count: Option<usize>,
}

impl RenderOnce for SidebarTabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let current = self.current;
        let tab = |which: Tab, id: &'static str, label: &'static str, count: Option<usize>| {
            let selected = current == which;
            let hover_fg = palette.text;
            let command = match which {
                Tab::Changes => workspace_commands::SHOW_CHANGES,
                Tab::History => workspace_commands::SHOW_HISTORY,
            };
            div()
                .id(id)
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .h(px(32.))
                .px(px(10.))
                .cursor_pointer()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(if selected { palette.text } else { palette.text_muted })
                .hover(move |s| s.text_color(hover_fg))
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    command::execute(command, window, cx);
                })
                .child(probe(if which == Tab::Changes { "tab:changes" } else { "tab:history" }))
                .child(label)
                .children(count.map(|n| badge(n.to_string(), &palette)))
                .when(selected, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(10.))
                            .right(px(10.))
                            .bottom(px(0.))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(palette.accent),
                    )
                })
        };
        div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(36.))
            .flex()
            .flex_row()
            .items_end()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .ml(px(4.))
                    .child(tab(Tab::Changes, "tab-changes", "Changes", self.changes_count))
                    .child(tab(Tab::History, "tab-history", "History", None)),
            )
            .child(div().flex_1())
            .child(
                div().h_full().flex().items_center().mr(px(6.)).child(
                    icon_button(
                        "refresh",
                        ic::REFRESH,
                        15.,
                        28.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        6.,
                    )
                    .bind_command(workspace_commands::REFRESH, cx)
                    .child(probe("refresh")),
                ),
            )
            .child(div().absolute().left(px(0.)).right(px(0.)).bottom(px(0.)).child(hline(palette.line)))
    }
}
