//! The sidebar's tab strip, 36 px: Changes (with the count of changes) and History, and the refresh button. Port of the
//! top row of `Views/Sidebar.axaml`; the tabs' contents are the cached areas `changes::ChangesTab` and
//! `history::HistoryTab`, which the window composes under it (C#: the panes of the sidebar's `Panel`).
//!
//! A component: the window draws it in every frame (it is small, and the tab and the count come from the
//! controller, which the window reads anyway). The tabs and the refresh button are commands: a tab follows its
//! command's state and tooltip (C#: "Open a repository first", "A bare repository has no working files" while it
//! cannot run). The strip is one tab stop (`TabNavigation="Once"`); Left and Right on it switch the tab.
//!
//! Accessibility (C#: the `TabStrip` named "Views" with `TabStripItem`s): a tab list with tabs, the selected one
//! marked, each with its command's tooltip as help text, its gesture as shortcut and unavailable while disabled.

use gpui::{App, FocusHandle, IntoElement, ParentElement, RenderOnce, Styled, Window, actions, div, prelude::*, px};
use sgd_workspace::commands::{repository_commands, workspace_commands};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::focus_stop;
use crate::kit::{badge, hline, ic, icon_button, probe, tip};
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};

actions!(sg_tabs, [PreviousTab, NextTab]);

/// Left and Right on the focused tab strip.
pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("left", PreviousTab, Some("SgTabs")),
        KeyBinding::new("right", NextTab, Some("SgTabs")),
    ]);
}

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
    /// The strip's focus (a tab stop; the window owns it).
    pub focus: FocusHandle,
    /// The Refresh button's (a tab stop).
    pub refresh: FocusHandle,
    /// The "Find in files" button's (a tab stop).
    pub find: FocusHandle,
}

impl RenderOnce for SidebarTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let current = self.current;
        let strip_focused = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let tab = |which: Tab, id: &'static str, label: &'static str, count: Option<usize>| {
            let selected = current == which;
            let command_id = match which {
                Tab::Changes => workspace_commands::SHOW_CHANGES,
                Tab::History => workspace_commands::SHOW_HISTORY,
            };
            let state = command::command(command_id, cx);
            let hover_fg = if state.enabled { palette.text } else { palette.text_disabled };
            let command = command_id;
            let mut a11y = A11y::new(gpui::Role::Tab, label).help(state.tooltip.clone()).selected(selected);
            if let Some(gesture) = &state.gesture {
                a11y = a11y.shortcut(gesture.clone());
            }
            div()
                .id(id)
                .a11y(a11y.disabled(!state.enabled))
                .tooltip(tip(state.tooltip.clone()))
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .h(px(32.))
                .px(px(10.))
                .cursor_pointer()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(if !state.enabled {
                    palette.text_disabled
                } else if selected {
                    palette.text
                } else {
                    palette.text_muted
                })
                .hover(move |s| s.text_color(hover_fg))
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    command::execute(command, window, cx);
                })
                .child(probe(if which == Tab::Changes { "tab:changes" } else { "tab:history" }))
                .child(label)
                .children(count.map(|n| badge(n.to_string(), &palette)))
                .when(selected && strip_focused, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .bottom(px(2.))
                            .left(px(2.))
                            .right(px(2.))
                            .rounded(px(4.))
                            .border(px(1.5))
                            .border_color(palette.focus_ring),
                    )
                })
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
                    .id("view-tabs")
                    .key_context("SgTabs")
                    .track_focus(&self.focus)
                    .a11y(A11y::new(gpui::Role::TabList, "Views"))
                    .on_action(move |_: &PreviousTab, window, cx| {
                        if current == Tab::History {
                            command::execute(workspace_commands::SHOW_CHANGES, window, cx);
                        }
                    })
                    .on_action(move |_: &NextTab, window, cx| {
                        if current == Tab::Changes {
                            command::execute(workspace_commands::SHOW_HISTORY, window, cx);
                        }
                    })
                    .flex()
                    .flex_row()
                    .ml(px(4.))
                    .child(tab(Tab::Changes, "tab-changes", "Changes", self.changes_count))
                    .child(tab(Tab::History, "tab-history", "History", None)),
            )
            .child(div().flex_1())
            .child(
                div().h_full().flex().items_center().mr(px(2.)).child(focus_stop(
                    icon_button(
                        "find-in-files",
                        ic::SEARCH,
                        15.,
                        28.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        6.,
                    )
                    .bind_command(repository_commands::FIND_IN_FILES, cx)
                    .a11y(command::command(repository_commands::FIND_IN_FILES, cx).a11y())
                    .child(probe("find-in-files")),
                    &self.find,
                    command::command(repository_commands::FIND_IN_FILES, cx).enabled,
                    |window, cx| {
                        command::execute(repository_commands::FIND_IN_FILES, window, cx);
                    },
                    window,
                    cx,
                )),
            )
            .child(
                div().h_full().flex().items_center().mr(px(6.)).child(focus_stop(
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
                    .a11y(command::command(workspace_commands::REFRESH, cx).a11y())
                    .child(probe("refresh")),
                    &self.refresh,
                    command::command(workspace_commands::REFRESH, cx).enabled,
                    |window, cx| {
                        command::execute(workspace_commands::REFRESH, window, cx);
                    },
                    window,
                    cx,
                )),
            )
            .child(div().absolute().left(px(0.)).right(px(0.)).bottom(px(0.)).child(hline(palette.line)))
    }
}
