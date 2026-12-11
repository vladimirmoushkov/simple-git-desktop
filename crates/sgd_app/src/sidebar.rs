//! The body: the sidebar (tabs, Changes lists, stash row, composer, History) and the comparison column. Ports
//! `Views/Sidebar.axaml`, `ChangesView.axaml`, `HistoryView.axaml`, `ComposerView.axaml` and `StashView.axaml` (the
//! collapsed row only).

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    Context, Div, Entity, IntoElement, ParentElement, SharedString, Stateful, Styled, Window, div, prelude::*, px,
    uniform_list,
};
use sgd_workspace::commands::{history_commands, workspace_commands};
use sgd_workspace::shell::ViewState;
use sgd_workspace::workflow::{ChangeSection as Section, FileItem};

use crate::assets::MONO_FONT;
use crate::items::status_color;
use crate::kit::{self, badge, hline, ic, icon, icon_button, middle_text, path_text, tip};
use crate::palette::Palette;
use crate::text_input::field_frame;
use crate::workspace::{Tab, Workspace};

fn grow(mut element: Div, factor: f32) -> Div {
    element.style().flex_grow = Some(factor);
    element.style().flex_basis = Some(gpui::relative(0.).into());
    element
}

impl Workspace {
    pub(crate) fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let tab = self.tab(cx);
        let has_session = self.controller.read(cx).has_session();
        let pane = has_session.then(|| match tab {
            Tab::Changes => self.changes_comparison.clone(),
            Tab::History => self.history_comparison.clone(),
        });
        let message: Option<SharedString> = if has_session || self.controller.read(cx).is_opening() {
            None
        } else if self.open_failed {
            Some("This folder could not be opened as a Git checkout.".into())
        } else if self.shell.read(cx).show_welcome(cx) {
            Some("Open a repository: start the app with the checkout's path.".into())
        } else {
            None
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(382.))
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(palette.panel_bg)
                    .child(self.render_tabs(&palette, cx))
                    .child(match tab {
                        Tab::Changes => self.render_changes(&palette, window, cx).into_any_element(),
                        Tab::History => self.render_history(&palette, window, cx).into_any_element(),
                    }),
            )
            .child(div().w(px(1.)).flex_none().h_full().bg(palette.line))
            .child(
                div().flex_1().min_w(px(0.)).h_full().bg(palette.surface_bg).children(match (pane, message) {
                    (Some(pane), _) => Some(div().size_full().child(pane).into_any_element()),
                    (None, Some(message)) => Some(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .text_color(palette.text_muted)
                            .child(message)
                            .into_any_element(),
                    ),
                    (None, None) => None,
                }),
            )
    }

    fn render_tabs(&mut self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *palette;
        let current = self.tab(cx);
        let tab = |which: Tab, id: &'static str, label: &'static str, count: Option<usize>, cx: &mut Context<Self>| {
            let selected = current == which;
            let hover_fg = palette.text;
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
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, window, cx| this.set_tab(which, window, cx)),
                )
                .child(kit::probe(if which == Tab::Changes { "tab:changes" } else { "tab:history" }))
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
        let changes_count = self.controller.read(cx).session().map(|session| session.status.changes.len());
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
                    .child(tab(Tab::Changes, "tab-changes", "Changes", changes_count, cx))
                    .child(tab(Tab::History, "tab-history", "History", None, cx)),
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
                    .tooltip(tip("Refresh (F5)"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.run_command(workspace_commands::REFRESH, window, cx)),
                    ),
                ),
            )
            .child(div().absolute().left(px(0.)).right(px(0.)).bottom(px(0.)).child(hline(palette.line)))
    }

    // -------------------------------------------------------------------------------------------------------------
    // Changes

    fn render_changes(&mut self, palette: &Palette, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *palette;
        let changes = self.changes.read(cx);
        let has_unstaged = changes.has_unstaged();
        let has_staged = changes.has_staged();
        let list_state = state_message(changes.list_state(), cx);
        let session = self.controller.read(cx).session().cloned();
        let branch = session.as_ref().map(|session| session.branch_name.clone()).unwrap_or_default();
        let current_branch = session.as_ref().and_then(|session| session.status.branch.clone());
        let stashes = self.controller.read(cx).stashes().read(cx);
        let stash_here = stashes
            .entries()
            .iter()
            .filter(|s| s.branch.as_deref().is_some_and(|b| Some(b) == current_branch.as_deref()))
            .count();
        let stash_total = stashes.count();

        let unstaged_section = has_unstaged.then(|| self.render_section(Section::Unstaged, &palette, cx));
        let staged_section = has_staged.then(|| self.render_section(Section::Staged, &palette, cx));

        div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .children(unstaged_section)
                    .when(has_unstaged && has_staged, |d| d.child(div().flex_none().h(px(7.))))
                    .children(staged_section)
                    .children(list_state.map(|text| state_overlay(text, &palette))),
            )
            .when(stash_total > 0, |d| d.child(self.render_stash_row(stash_total, stash_here, &palette)))
            .child(self.render_composer(&branch, &palette, window, cx))
    }

    fn render_section(&mut self, section: Section, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let palette = *palette;
        let (title, rows, add_icon, add_tip, id) = match section {
            Section::Unstaged => {
                ("Unstaged", self.changes.read(cx).unstaged().clone(), ic::PLUS, "Stage all changes", "unstaged")
            }
            Section::Staged => {
                ("Staged", self.changes.read(cx).staged().clone(), ic::MINUS, "Unstage all changes", "staged")
            }
        };
        let count = rows.len();
        let handle = match section {
            Section::Unstaged => self.unstaged_scroll.clone(),
            Section::Staged => self.staged_scroll.clone(),
        };
        let header = div()
            .flex_none()
            .h(px(28.))
            .mx(px(6.))
            .ml(px(12.))
            .when(section == Section::Unstaged, |d| d.mt(px(4.)))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_muted)
                    .child(title),
            )
            .child(div().ml(px(6.)).child(badge(count.to_string(), &palette)))
            .child(div().flex_1())
            .child(
                icon_button(
                    (if section == Section::Unstaged { "stage-all" } else { "unstage-all" }, 0usize),
                    add_icon,
                    14.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .tooltip(tip(add_tip)),
            )
            .child(
                icon_button(
                    (if section == Section::Unstaged { "more-unstaged" } else { "more-staged" }, 0usize),
                    ic::MORE,
                    14.,
                    22.,
                    palette.text_muted,
                    palette.row_hover,
                    palette.text,
                    4.,
                )
                .tooltip(tip("More")),
            );
        let list = uniform_list(
            id,
            count,
            cx.processor(move |this: &mut Workspace, range: Range<usize>, _window, cx| {
                let changes = this.changes.read(cx);
                let rows = changes.list_of(section).clone();
                let selection = changes.selection().clone();
                let palette = *Palette::get(cx);
                range
                    .filter_map(|ix| {
                        let row = rows.get(ix)?;
                        let selected = selection.section() == section && selection.contains(row);
                        Some(file_row(section, ix, row, selected, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&handle);
        let bar = kit::scrollbar(&handle, &palette);
        let mut container = div()
            .flex()
            .flex_col()
            .min_h(px(0.))
            .child(header)
            .child(div().relative().flex_1().min_h(px(0.)).overflow_hidden().child(list).children(bar));
        container.style().flex_basis = Some(gpui::relative(0.).into());
        container.style().flex_grow = Some(1.);
        // A section is only as tall as its rows (plus the header) until both sections compete for the space.
        let content = 28.0 + 26.0 * count as f32 + if section == Section::Unstaged { 4.0 } else { 0.0 };
        container.style().max_size.height = Some(px(content + 1.).into());
        container
    }

    fn render_stash_row(&self, total: usize, here: usize, palette: &Palette) -> impl IntoElement {
        let palette = *palette;
        let hover = palette.row_hover;
        div()
            .id("stash-row")
            .flex_none()
            .w_full()
            .h(px(32.))
            .pl(px(12.))
            .pr(px(10.))
            .border_t_1()
            .border_color(palette.line)
            .flex()
            .flex_row()
            .items_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(icon(ic::ARCHIVE, 15., palette.text_muted))
            .child(div().ml(px(8.)).child("Stashes"))
            .child(div().ml(px(6.)).child(badge(total.to_string(), &palette)))
            .child(div().flex_1())
            .when(here > 0, |d| {
                d.child(
                    div()
                        .ml(px(8.))
                        .mr(px(6.))
                        .text_size(px(11.))
                        .text_color(palette.accent)
                        .child(format!("{here} from this branch")),
                )
            })
            .child(icon(ic::CHEVRON_RIGHT, 14., palette.text_muted))
    }

    fn render_composer(
        &mut self,
        branch: &str,
        palette: &Palette,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = *palette;
        let identity = self.shell.read(cx).identity().cloned();
        let (name, initials) = match &identity {
            Some(identity) => {
                let initials: String = identity
                    .name
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .take(2)
                    .flat_map(|c| c.to_uppercase())
                    .collect();
                (identity.name.clone(), initials)
            }
            None => ("Set your name and email".to_string(), "?".to_string()),
        };
        let has_identity = identity.is_some();
        div()
            .flex_none()
            .w_full()
            .p(px(8.))
            .border_t_1()
            .border_color(palette.line)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(64.))
                    .rounded(px(6.))
                    .bg(palette.field_bg)
                    .border_1()
                    .border_color(palette.line_strong)
                    .px(px(8.))
                    .py(px(8.))
                    .text_color(palette.text_subtle)
                    .child("Commit message")
                    .child(div().absolute().top(px(4.)).right(px(4.)).child(icon_button(
                        "expand-editor",
                        ic::EXPAND,
                        13.,
                        22.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        4.,
                    ))),
            )
            .child(
                div()
                    .id("identity-chip")
                    .flex()
                    .flex_row()
                    .items_center()
                    .self_start()
                    .h(px(28.))
                    .min_w(px(57.))
                    .max_w_full()
                    .pl(px(4.))
                    .pr(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover({
                        let hover = palette.row_hover;
                        move |s| s.bg(hover)
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .size(px(20.))
                            .mr(px(7.))
                            .rounded_full()
                            .bg(palette.accent_soft)
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.accent)
                            .child(initials),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .mr(px(7.))
                            .text_color(if has_identity { palette.text } else { palette.text_subtle })
                            .child(name),
                    )
                    .child(icon(ic::CHEVRON_DOWN, 13., palette.text_subtle)),
            )
            .child(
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
                    .child(div().ml(px(4.)).min_w(px(0.)).flex().child(
                        middle_text(branch.to_string(), palette.accent_text).weight(gpui::FontWeight::SEMIBOLD),
                    )),
            )
    }

    // -------------------------------------------------------------------------------------------------------------
    // History

    fn render_history(&mut self, palette: &Palette, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *palette;
        let search = field_frame(&self.search, Some(ic::SEARCH), window, cx);
        let history = self.history.read(cx);
        let filter_enabled = history.can_filter_files();
        let filter =
            field_frame(&self.file_filter, Some(ic::FILTER), window, cx).when(!filter_enabled, |d| d.opacity(0.6));
        let history = self.history.read(cx);
        let count = history.commits().len();
        let files_count = history.visible_files().len();
        let summary = history.summary().clone();
        let summary_tooltip = history.summary_tooltip().clone();
        let can_newer = history.can_go_newer();
        let can_older = history.can_go_older();
        let selected = history.selected_commit().cloned();
        let subject: SharedString =
            selected.as_ref().map(|r| r.subject.clone()).unwrap_or_else(|| "Select a commit".into());
        let short_id: SharedString = selected.as_ref().map(|r| r.short_id.clone()).unwrap_or_default();
        let tooltip: SharedString = selected.as_ref().map(|r| r.tooltip.clone()).unwrap_or_default();
        let files_summary = history.files_summary().clone();
        let commits_state = state_message(history.commits_state(), cx);
        let files_state = state_message(history.files_state(), cx);

        let commit_list = uniform_list(
            "commits",
            count,
            cx.processor(|this: &mut Workspace, range: Range<usize>, _window, cx| {
                let palette = *Palette::get(cx);
                range.filter_map(|index| this.render_commit_row(index, &palette, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.commits_scroll)
        .size_full();
        let files_list = uniform_list(
            "commit-files",
            files_count,
            cx.processor(|this: &mut Workspace, range: Range<usize>, _window, cx| {
                let palette = *Palette::get(cx);
                let history = this.history.read(cx);
                let files = history.visible_files().clone();
                let shown = history.selected_file().cloned();
                range
                    .filter_map(|index| {
                        let row = files.get(index)?;
                        let selected = shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, row));
                        Some(commit_file_row(index, row, selected, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.files_scroll)
        .size_full();

        let commits_bar = kit::scrollbar(&self.commits_scroll, &palette);
        let files_bar = kit::scrollbar(&self.files_scroll, &palette);
        div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .flex_col()
            .child(div().flex_none().mx(px(8.)).mt(px(8.)).mb(px(6.)).child(search))
            .child(
                grow(div().relative().min_h(px(132.)).overflow_hidden(), 3.)
                    .child(commit_list)
                    .children(commits_bar)
                    .children(commits_state.map(|text| state_overlay(text, &palette))),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(28.))
                    .ml(px(12.))
                    .mr(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("history-summary")
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .tooltip(tip(summary_tooltip))
                            .child(summary),
                    )
                    .child(pager_button("newer", ic::CHEVRON_LEFT, "Newer commits", can_newer, &palette).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.run_command(history_commands::NEWER_COMMITS, window, cx)
                        }),
                    ))
                    .child(pager_button("older", ic::CHEVRON_RIGHT, "Older commits", can_older, &palette).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.run_command(history_commands::OLDER_COMMITS, window, cx)
                        }),
                    )),
            )
            .child(hline(palette.line))
            .child(
                div()
                    .flex_none()
                    .ml(px(12.))
                    .mr(px(8.))
                    .mt(px(8.))
                    .mb(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .child(
                                div()
                                    .id("commit-header")
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .tooltip(tip(tooltip))
                                    .child(div().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(subject))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .text_size(px(11.))
                                            .text_color(palette.text_muted)
                                            .child(div().font_family(MONO_FONT).child(short_id))
                                            .when(!files_summary.is_empty(), |d| {
                                                d.child(div().whitespace_nowrap().child("  ·  "))
                                                    .child(div().truncate().child(files_summary))
                                            }),
                                    ),
                            )
                            .child(
                                icon_button(
                                    "copy-id",
                                    ic::COPY,
                                    14.,
                                    22.,
                                    palette.text_muted,
                                    palette.row_hover,
                                    palette.text,
                                    4.,
                                )
                                .ml(px(4.))
                                .tooltip(tip("Copy the commit ID"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.run_command(history_commands::COPY_SHOWN_COMMIT_ID, window, cx)
                                })),
                            ),
                    )
                    .child(filter),
            )
            .child(
                grow(div().relative().min_h(px(78.)).overflow_hidden(), 2.)
                    .child(files_list)
                    .children(files_bar)
                    .children(files_state.map(|text| state_overlay(text, &palette))),
            )
    }

    fn render_commit_row(&self, view_index: usize, palette: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let history = self.history.read(cx);
        let row = history.commits().get(view_index)?.clone();
        let selected = history.selected_commits().iter().any(|item| Arc::ptr_eq(item, &row));
        let unpushed = row.is_unpushed();
        let palette = *palette;
        let hover = palette.row_hover;
        Some(
            div()
                .id(("commit", view_index))
                .w_full()
                .h(px(46.))
                .py(px(1.))
                .px(px(4.))
                .cursor_pointer()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.select_commit_ix(view_index, cx)),
                )
                .tooltip(tip(row.tooltip.clone()))
                .child(kit::probe(format!("commit:{view_index}")))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(4.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .when(selected, |d| d.bg(palette.row_selected))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .when(selected, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(5.))
                                    .bottom(px(5.))
                                    .w(px(2.))
                                    .rounded(px(1.))
                                    .bg(palette.accent),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .when(unpushed, |d| d.child(icon(ic::ARROW_UP, 12., palette.accent).mr(px(6.))))
                                        .child(div().min_w(px(0.)).truncate().child(row.subject.clone())),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .min_w(px(0.))
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(div().flex_none().font_family(MONO_FONT).child(row.short_id.clone()))
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .max_w(px(180.))
                                                .truncate()
                                                .whitespace_nowrap()
                                                .child(format!("  ·  {}  ·  ", row.author)),
                                        )
                                        .child(div().flex_none().child(row.relative_date.clone())),
                                ),
                        ),
                ),
        )
    }
}

fn pager_button(
    id: &'static str,
    path: &'static str,
    tooltip: &'static str,
    enabled: bool,
    palette: &Palette,
) -> Stateful<Div> {
    let color = if enabled { palette.text_muted } else { palette.text_disabled };
    let button = icon_button(id, path, 14., 22., color, palette.row_hover, palette.text, 4.).tooltip(tip(tooltip));
    if enabled { button } else { button.cursor_default() }
}

/// A Changes row (`ChangesView.axaml`, 26 px): file name, muted folder, the row action on hover or selection, the
/// coloured status letter.
fn file_row(
    section: Section,
    ix: usize,
    row: &Arc<FileItem>,
    selected: bool,
    palette: &Palette,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let id_name = if section == Section::Unstaged { "unstaged-row" } else { "staged-row" };
    div()
        .id((id_name, ix))
        .group("file-row")
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| this.select_file(section, ix, cx)))
        .tooltip(tip(row.tooltip.clone()))
        .child(kit::probe(format!("{}:{ix}", if section == Section::Unstaged { "unstaged" } else { "staged" })))
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(4.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .when(selected, |d| d.bg(palette.row_selected))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .when(selected, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(5.))
                            .bottom(px(5.))
                            .w(px(2.))
                            .rounded(px(1.))
                            .bg(palette.accent),
                    )
                })
                .child(path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted))
                .when_some(row.submodule_tag.clone(), |d, tag| d.child(div().ml(px(6.)).child(kit::tag(tag, &palette))))
                .child(
                    div()
                        .ml(px(4.))
                        .invisible()
                        .when(selected, |d| d.visible())
                        .group_hover("file-row", |d| d.visible())
                        .child(icon_button(
                            "row-action",
                            if row.staged { ic::MINUS } else { ic::PLUS },
                            14.,
                            22.,
                            palette.text_muted,
                            palette.row_selected_inactive,
                            palette.text,
                            4.,
                        )),
                )
                .child(status_letter(row, &palette).ml(px(4.)).mr(px(2.))),
        )
}

fn status_letter(row: &FileItem, palette: &Palette) -> Div {
    div()
        .w(px(14.))
        .flex_none()
        .flex()
        .justify_center()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(status_color(row.status_kind, palette))
        .child(row.letter.clone())
}

/// A row of a commit's file list (24 px content, like Changes without the row action).
fn commit_file_row(
    view_index: usize,
    row: &Arc<FileItem>,
    selected: bool,
    palette: &Palette,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let palette = *palette;
    let hover = palette.row_hover;
    let rename = row.old_path.as_ref().map(|old| format!("{old} → {}", row.path));
    div()
        .id(("commit-file", view_index))
        .w_full()
        .h(px(26.))
        .py(px(1.))
        .px(px(4.))
        .cursor_pointer()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |this, _, _, cx| this.select_commit_file(view_index, cx)),
        )
        .tooltip(tip(row.tooltip.clone()))
        .child(kit::probe(format!("file:{view_index}")))
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(4.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .when(selected, |d| d.bg(palette.row_selected))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .when(selected, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(5.))
                            .bottom(px(5.))
                            .w(px(2.))
                            .rounded(px(1.))
                            .bg(palette.accent),
                    )
                })
                .child(match rename {
                    Some(text) => {
                        div().flex_1().min_w(px(0.)).flex().child(middle_text(text, palette.text)).into_any_element()
                    }
                    None => path_text(row.name.clone(), row.directory.clone(), palette.text, palette.text_muted)
                        .into_any_element(),
                })
                .child(status_letter(row, &palette).ml(px(6.)).mr(px(2.))),
        )
}

/// The list's centered message (C#: the `ViewState` overlay), when it shows one.
fn state_message(state: &Entity<ViewState>, cx: &gpui::App) -> Option<SharedString> {
    let state = state.read(cx);
    state.is_visible().then(|| state.message().clone()).filter(|text| !text.is_empty())
}

/// The muted text over a list (no changes, reading, nothing matches).
fn state_overlay(text: SharedString, palette: &Palette) -> Div {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .text_color(palette.text_muted)
        .child(text)
}
