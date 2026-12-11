//! The History tab: the branch row, the search box, the commit list with its selection bar and pager, the shown
//! commit's header, the file filter and the commit's files. Port of `Views/HistoryView.axaml(.cs)`. Owner: agent D.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `HistoryView.axaml` (layout, the commit header, the pager) | `mod.rs` |
//! | `BranchRow`, `BranchPicker`, `OtherBranchNote` | `branch_row.rs` |
//! | `SearchBox`, Clear search, `MarksLegend` | `search.rs` |
//! | the `Commits` item template, the context menu | `commit_list.rs` |
//! | `SquashBar` | `selection_bar.rs` |
//! | `ParentPicker`, `FileFilterBox`, `CommitFiles` | `files.rs` |
//!
//! An entity embedded as a cached area (`views::area`): it reads the `HistoryWorkflow` and owns the two text boxes
//! (search and file filter) and the lists' scroll positions. The window forwards Up and Down to `move_selection`,
//! Primary+F to `focus_search` and the bench's scrolls to `scroll_into_view`.

mod branch_row;
mod commit_list;
mod files;
mod search;
mod selection_bar;

use std::sync::Arc;

use gpui::{
    Context, Entity, Focusable as _, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::HistoryWorkflow;

use crate::assets::MONO_FONT;
use crate::kit::{self, hline, ic, icon_button, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};
use crate::views::command::BindCommand as _;
use crate::views::probe::probe_scope;
use crate::views::rows::{grow, state_message, state_overlay};
use crate::views::{SelectionShown, redraw_on};

/// Which History list a row index belongs to (the bounds ids `commit:<i>` and `file:<i>`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryList {
    Commits,
    Files,
}

pub struct HistoryTab {
    history: Entity<HistoryWorkflow>,
    search: Entity<TextInput>,
    file_filter: Entity<TextInput>,
    commits_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    selection_shown: SelectionShown,
    _subscriptions: Vec<Subscription>,
}

impl HistoryTab {
    pub fn new(history: Entity<HistoryWorkflow>, selection_shown: SelectionShown, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search commits by ID or message", cx));
        let file_filter = cx.new(|cx| TextInput::new("Filter changed files", cx));
        let (commits_state, files_state) = {
            let history = history.read(cx);
            (history.commits_state().clone(), history.files_state().clone())
        };
        let mut subscriptions = vec![
            redraw_on(&history, cx),
            redraw_on(&commits_state, cx),
            redraw_on(&files_state, cx),
            cx.subscribe(&search, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| history.set_search_text(&text, cx));
                }
                TextInputEvent::Confirm => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| {
                        history.set_search_text(&text, cx);
                        history.search(cx);
                    });
                }
                TextInputEvent::Cancel => {
                    input.update(cx, |input, cx| input.set_text("", cx));
                    this.history.update(cx, |history, cx| history.clear_search(cx));
                }
            }),
            cx.subscribe(&file_filter, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.history.update(cx, |history, cx| history.set_file_filter(&text, cx));
                }
                TextInputEvent::Cancel => input.update(cx, |input, cx| input.set_text("", cx)),
                TextInputEvent::Confirm => {}
            }),
            // The search box follows the workflow when it clears the search itself (Esc, Clear search, a new
            // checkout).
            cx.observe(&history, |this, history, cx| {
                if history.read(cx).search_text().is_empty() && !this.search.read(cx).is_empty() {
                    this.search.update(cx, |input, cx| input.set_text("", cx));
                }
            }),
        ];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        HistoryTab {
            history,
            search,
            file_filter,
            commits_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            selection_shown,
            _subscriptions: subscriptions,
        }
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_1().min_h(px(0.)).w_full()
    }

    /// Primary+F: the search box takes the keyboard.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// A click on a commit row: selects it alone.
    pub fn select_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let Some(item) = history.commits().get(index).cloned() else { return };
        if history.selected_commit().is_some_and(|selected| Arc::ptr_eq(selected, &item))
            && history.selection_count() == 1
        {
            return;
        }
        self.selection_shown.mark();
        self.history.update(cx, |history, cx| history.set_selection(vec![item.clone()], Some(item), cx));
    }

    /// A click on a row of the commit's files: shows that file.
    pub fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let Some(file) = history.visible_files().get(index).cloned() else { return };
        if history.selected_file().is_some_and(|selected| Arc::ptr_eq(selected, &file)) {
            return;
        }
        self.selection_shown.mark();
        self.history.update(cx, |history, cx| history.select_file(Some(file), cx));
    }

    /// Up and down: the next or previous commit.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let history = self.history.read(cx);
        let commits = history.commits().clone();
        if commits.is_empty() {
            return;
        }
        let current =
            history.selected_commit().and_then(|selected| commits.iter().position(|item| Arc::ptr_eq(item, selected)));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, commits.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_commit(next, cx);
        self.commits_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Scrolls a list so its row `index` is drawn (C#: `ListBox.ScrollIntoView`).
    pub fn scroll_into_view(&mut self, list: HistoryList, index: usize, cx: &mut Context<Self>) {
        let handle = match list {
            HistoryList::Commits => &self.commits_scroll,
            HistoryList::Files => &self.files_scroll,
        };
        handle.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }
}

impl Render for HistoryTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let search = search::search_box(&self.search, window, cx);
        let history = self.history.read(cx);
        let filter_enabled = history.can_filter_files();
        let filter =
            field_frame(&self.file_filter, Some(ic::FILTER), window, cx).when(!filter_enabled, |d| d.opacity(0.6));
        let history = self.history.read(cx);
        let count = history.commits().len();
        let files_count = history.visible_files().len();
        let summary = history.summary().clone();
        let summary_tooltip = history.summary_tooltip().clone();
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
            cx.processor(|this: &mut HistoryTab, range: std::ops::Range<usize>, _window, cx| {
                let palette = *Palette::get(cx);
                range.filter_map(|index| this.render_commit_row(index, &palette, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.commits_scroll)
        .size_full();
        let files_list = uniform_list(
            "commit-files",
            files_count,
            cx.processor(|this: &mut HistoryTab, range: std::ops::Range<usize>, _window, cx| {
                let palette = *Palette::get(cx);
                let history = this.history.read(cx);
                let files = history.visible_files().clone();
                let shown = history.selected_file().cloned();
                range
                    .filter_map(|index| {
                        let row = files.get(index)?;
                        let selected = shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, row));
                        Some(files::commit_file_row(index, row, selected, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.files_scroll)
        .size_full();

        let commits_bar = kit::scrollbar(&self.commits_scroll, &palette);
        let files_bar = kit::scrollbar(&self.files_scroll, &palette);
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .children(branch_row::branch_row(cx))
            .child(search)
            .child(
                grow(div().relative().min_h(px(132.)).overflow_hidden(), 3.)
                    .child(commit_list)
                    .children(commits_bar)
                    .children(commits_state.map(|text| state_overlay(text, &palette))),
            )
            .children(selection_bar::selection_bar(cx))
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
                    .child(commit_list::pager_button(
                        "newer",
                        ic::CHEVRON_LEFT,
                        history_commands::NEWER_COMMITS,
                        &palette,
                        cx,
                    ))
                    .child(commit_list::pager_button(
                        "older",
                        ic::CHEVRON_RIGHT,
                        history_commands::OLDER_COMMITS,
                        &palette,
                        cx,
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
                                .bind_command(history_commands::COPY_SHOWN_COMMIT_ID, cx),
                            ),
                    )
                    .child(filter),
            )
            .child(
                grow(div().relative().min_h(px(78.)).overflow_hidden(), 2.)
                    .child(files_list)
                    .children(files_bar)
                    .children(files_state.map(|text| state_overlay(text, &palette))),
            );
        probe_scope(cx.entity_id(), content)
    }
}
