//! The History tab: the branch row, the search box, the commit list with its selection bar and pager, the shown
//! commit's header, the file filter and the commit's files. Port of `Views/HistoryView.axaml(.cs)`. Owner: agent D.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `HistoryView.axaml` (layout, the pager) | `mod.rs` |
//! | `BranchRow`, `BranchPicker`, `OtherBranchNote` | `branch_row.rs` |
//! | `SearchBox`, Clear search, `MarksLegend` | `search.rs` |
//! | the `Commits` item template, the selection logic, the context menu | `commit_list.rs` |
//! | `SquashBar` | `selection_bar.rs` |
//! | the commit header, `ParentPicker`, `FileFilterBox`, `CommitFiles` and its context menu | `files.rs` |
//! | `EmptyState` over the lists | `state.rs` |
//!
//! An entity embedded as a cached area (`views::area`): it reads the `HistoryWorkflow` and owns the two text boxes
//! (search and file filter), the two pickers, the two context menus and the lists' scroll positions. The window
//! forwards Up and Down to `move_selection`, Primary+F to `focus_search` and the bench's scrolls to
//! `scroll_into_view`. Like `HistoryView.axaml.cs`, it keeps the list and the workflow in step: the workflow owns the
//! selection, a click or a key changes it through `set_selection`, and a selection the workflow makes by itself (a
//! restore, a cherry-pick's result) is scrolled into view.

mod branch_row;
mod commit_list;
mod compare_pane;
#[cfg(any(test, feature = "selfcheck"))]
mod compare_tests;
#[cfg(any(test, feature = "selfcheck"))]
mod file_tests;
mod files;
mod find_pane;
#[cfg(any(test, feature = "selfcheck"))]
pub(crate) mod find_tests;
mod search;
mod selection_bar;
mod state;
#[cfg(any(test, feature = "selfcheck"))]
pub(crate) mod tests;

use std::sync::Arc;

use gpui::{
    Context, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement, Render, Styled, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::{
    CommitItem, CompareWorkflow, FileHistoryOf, FileItem, FindWorkflow, HistoryActions, HistoryWorkflow,
};

use self::compare_pane::ComparePane;
use self::find_pane::FindPane;

use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{CommandMenu, Dropdown, DropdownEvent, focus_stop};
use crate::kit::{self, hline, ic, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};
use crate::views::command;
use crate::views::probe::probe_scope;
use crate::views::rows::{Step, grow, keyboard_in};
use crate::views::{SelectionShown, redraw_on};

/// C#: `MaxLength="240"` of the search box.
const SEARCH_MAX_LENGTH: usize = 240;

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
    branch_picker: Entity<Dropdown>,
    parent_picker: Entity<Dropdown>,
    pub(super) compare_pane: Entity<ComparePane>,
    compare: Entity<CompareWorkflow>,
    find_pane: Entity<FindPane>,
    find: Entity<FindWorkflow>,
    commit_menu: Entity<CommandMenu>,
    file_menu: Entity<CommandMenu>,
    commits_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    selection_shown: SelectionShown,
    /// The window's focus handle of the lists (the sidebar column's): a right press hands it focus before its menu
    /// opens, so the menu returns there (docs/RUST.md, "Focus and keys").
    focus: FocusHandle,
    /// The changed files' own focus: a tab stop inside the sidebar, in which Up and Down move from file to file.
    files_focus: FocusHandle,
    /// The pager's two buttons and "Copy commit ID", each a tab stop.
    stops: [FocusHandle; 3],
    /// The branch row's "Compare branches…".
    compare_stop: FocusHandle,
    /// The cross of "Only src/a.rs".
    only_stop: FocusHandle,
    /// The selection bar's button and its ×.
    selection_stops: [FocusHandle; 2],
    /// The row a Shift-click extends from (the last plain or Ctrl-click).
    anchor: Option<usize>,
    /// The user changed the selection in the list: it is on screen already, so it is not scrolled to.
    suppress_scroll: bool,
    /// What the last change of the workflow showed, to tell a new selection or a new file list from other changes.
    last_shown: Option<Arc<CommitItem>>,
    last_files: Arc<Vec<Arc<FileItem>>>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryTab {
    pub fn new(
        history: Entity<HistoryWorkflow>,
        compare: Entity<CompareWorkflow>,
        find: Entity<FindWorkflow>,
        selection_shown: SelectionShown,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| TextInput::new("Search commits by ID or message", cx).label("Search commits").tab_stop(true));
        let file_filter = cx.new(|cx| TextInput::new("Filter changed files", cx).label("Filter changed files"));
        let branch_picker = cx.new(|cx| {
            Dropdown::new("branch-picker-box", "History of", cx)
                .searchable("Find a branch")
                .list_fits_rows()
                .opens_on_enter()
        });
        let parent_picker = cx.new(|cx| Dropdown::new("parent-picker-box", "Compare with parent", cx));
        let commit_menu = cx.new(|cx| CommandMenu::new("Commit actions", cx));
        let file_menu = cx.new(|cx| CommandMenu::new("File actions", cx));
        let (commits_state, files_state, last_shown, last_files) = {
            let history = history.read(cx);
            (
                history.commits_state().clone(),
                history.files_state().clone(),
                history.selected_commit().cloned(),
                history.files().clone(),
            )
        };
        let compare_pane = cx.new(|cx| ComparePane::new(compare.clone(), selection_shown.clone(), focus.clone(), cx));
        let find_pane = cx.new(|cx| FindPane::new(find.clone(), focus.clone(), cx));
        let mut subscriptions = vec![
            redraw_on(&find, cx),
            redraw_on(&compare, cx),
            redraw_on(&history, cx),
            redraw_on(&commits_state, cx),
            redraw_on(&files_state, cx),
            cx.subscribe(&search, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    if text.chars().count() > SEARCH_MAX_LENGTH {
                        let kept: String = text.chars().take(SEARCH_MAX_LENGTH).collect();
                        input.update(cx, |input, cx| input.set_text(&kept, cx));
                        this.history.update(cx, |history, cx| history.set_search_text(&kept, cx));
                        return;
                    }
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
                    // Esc clears while there is text or a search; in an empty box it does what it does elsewhere in
                    // History: "Only src/a.rs" goes.
                    let idle = {
                        let history = this.history.read(cx);
                        input.read(cx).is_empty() && !history.is_search_active() && !history.has_search_text()
                    };
                    if idle {
                        // (the box is left alone: it follows the search that may come back)
                        this.history.update(cx, |history, cx| history.show_all_commits(cx));
                    } else {
                        input.update(cx, |input, cx| input.set_text("", cx));
                        this.history.update(cx, |history, cx| history.clear_search(cx));
                    }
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
            cx.subscribe(&branch_picker, |this, _, event: &DropdownEvent, cx| {
                let DropdownEvent::Selected(key) = event;
                let branch = this
                    .history
                    .read(cx)
                    .branches()
                    .iter()
                    .find(|branch| &branch_row::branch_key(branch) == key)
                    .cloned();
                if let Some(branch) = branch {
                    this.history.update(cx, |history, cx| history.select_branch(&branch, cx));
                }
            }),
            cx.subscribe(&parent_picker, |this, _, event: &DropdownEvent, cx| {
                let DropdownEvent::Selected(key) = event;
                let choice = this
                    .history
                    .read(cx)
                    .parent_choices()
                    .iter()
                    .find(|choice| choice.id.as_str() == key.as_ref())
                    .cloned();
                if choice.is_some() {
                    this.history.update(cx, |history, cx| history.set_selected_parent(choice, cx));
                }
            }),
            // The search box follows the workflow when it clears the search itself (Esc, Clear search, a new
            // checkout), starts one ("Show in History") or brings one back (after one file's history), and the files'
            // filter goes with the commit it was for; a selection the workflow makes by itself is scrolled to; another
            // commit's or parent's files start at the top (C#: `OnWorkflowChanged`).
            cx.observe(&history, |this, history, cx| {
                let text = history.read(cx).search_text().to_string();
                if this.search.read(cx).text() != text {
                    this.search.update(cx, |input, cx| input.set_text(&text, cx));
                }
                if history.read(cx).file_filter().is_empty() && !this.file_filter.read(cx).is_empty() {
                    this.file_filter.update(cx, |input, cx| input.set_text("", cx));
                }
                this.follow_workflow(cx);
            }),
        ];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        HistoryTab {
            compare_pane,
            compare,
            find_pane,
            find,
            history,
            search,
            file_filter,
            branch_picker,
            parent_picker,
            commit_menu,
            file_menu,
            commits_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            selection_shown,
            focus,
            files_focus: cx.focus_handle(),
            stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            selection_stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            compare_stop: cx.focus_handle().tab_stop(true),
            only_stop: cx.focus_handle().tab_stop(true),
            anchor: None,
            suppress_scroll: false,
            last_shown,
            last_files,
            _subscriptions: subscriptions,
        }
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_1().min_h(px(0.)).w_full()
    }

    /// The commits list has no place of its own in the Tab order (it is the sidebar's focus): Tab reaches it after
    /// this, the search box.
    pub fn list_anchor(&self, cx: &gpui::App) -> FocusHandle {
        if self.comparing(cx) {
            return self.compare_pane.read(cx).list_anchor(cx);
        }
        if self.finding(cx) {
            return self.find_pane.read(cx).list_anchor(cx);
        }
        self.search.read(cx).focus_handle(cx)
    }

    /// The page "Compare branches" covers History.
    pub fn comparing(&self, cx: &gpui::App) -> bool {
        self.compare.read(cx).is_open()
    }

    /// The page "Find in files" covers History.
    pub fn finding(&self, cx: &gpui::App) -> bool {
        !self.comparing(cx) && self.find.read(cx).is_open()
    }

    /// The window's part of "Find in files", done once.
    pub fn connect_find(&mut self, actions: Entity<HistoryActions>, window: &mut Window, cx: &mut Context<Self>) {
        self.find_pane.update(cx, |pane, cx| pane.connect(actions, window, cx));
    }

    /// A box of "Find in files" has the keyboard.
    pub fn find_field_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.finding(cx) && self.find_pane.read(cx).field_focused(window, cx)
    }

    /// Down from such a box into what was found; false with nothing found.
    pub fn enter_find_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.find_pane.update(cx, |pane, cx| pane.enter_list(window, cx))
    }

    /// The keys of the pages "Compare branches" and "Find in files", and Esc while the list holds the commits of one file.
    pub fn handle_key(&mut self, event: &gpui::KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.finding(cx) {
            return self.find_pane.update(cx, |pane, cx| pane.handle_key(event, window, cx));
        }
        if self.comparing(cx) {
            return self.compare_pane.update(cx, |pane, cx| pane.handle_key(event, window, cx));
        }
        // (in a menu, a picker or a box the key is theirs)
        let theirs = self.commit_menu.read(cx).is_open()
            || self.file_menu.read(cx).is_open()
            || self.branch_picker.read(cx).is_open()
            || self.parent_picker.read(cx).is_open()
            || self.search.read(cx).focus_handle(cx).is_focused(window)
            || self.file_filter.read(cx).focus_handle(cx).is_focused(window);
        let plain = !event.keystroke.modifiers.modified();
        if !plain || theirs || self.history.read(cx).only_file().is_none() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.history.update(cx, |history, cx| history.show_all_commits(cx)),
            // (on a commit that moved the file on: the history under the new name)
            "enter" if self.focus.is_focused(window) => {
                let Some(to) = self.history.read(cx).selected_commit().and_then(|row| row.renamed_to.clone()) else {
                    return false;
                };
                self.history.update(cx, |history, cx| history.show_file_history(&to, FileHistoryOf::Shown, cx));
            }
            _ => return false,
        }
        true
    }

    /// Primary+F: the search box takes the keyboard.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// The search box has the keyboard (Down there moves into the results, C#: `OnSearchKeyDown`).
    pub fn search_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Whether the list has commits to move into.
    pub fn has_commits(&self, cx: &gpui::App) -> bool {
        !self.history.read(cx).commits().is_empty()
    }

    /// The workflow changed: scroll to a selection it made, and start a new file list at the top.
    fn follow_workflow(&mut self, cx: &mut Context<Self>) {
        let user = std::mem::take(&mut self.suppress_scroll);
        let history = self.history.read(cx);
        let shown = history.selected_commit().cloned();
        let same = match (&shown, &self.last_shown) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let files = history.files().clone();
        let new_files = !Arc::ptr_eq(&files, &self.last_files);
        let index = shown
            .as_ref()
            .filter(|_| !same && !user)
            .and_then(|shown| history.commits().iter().position(|item| Arc::ptr_eq(item, shown)));
        let file = history
            .selected_file()
            .filter(|_| new_files)
            .and_then(|shown| history.visible_files().iter().position(|item| Arc::ptr_eq(item, shown)));
        self.last_shown = shown;
        self.last_files = files;
        if let Some(index) = index {
            self.commits_scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
        if new_files {
            // (the file that is selected at once is not always the first: "Show in History" names one)
            match file.filter(|index| *index > 0) {
                Some(index) => self.files_scroll.scroll_to_item(index, gpui::ScrollStrategy::Center),
                None => self.files_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top),
            }
        }
    }

    /// The arrows, Home, End and the page keys: another commit.
    pub fn move_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.comparing(cx) {
            self.compare_pane.update(cx, |pane, cx| pane.move_selection(step, cx));
            return;
        }
        if self.finding(cx) {
            self.find_pane.update(cx, |pane, cx| pane.move_selection(step, cx));
            return;
        }
        let history = self.history.read(cx);
        let commits = history.commits().clone();
        let current =
            history.selected_commit().and_then(|selected| commits.iter().position(|item| Arc::ptr_eq(item, selected)));
        let Some(next) = step.from(current, commits.len(), &self.commits_scroll) else { return };
        self.click_commit(next, gpui::Modifiers::none(), cx);
        self.commits_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The same keys with Shift: the selection grows (or shrinks) from its anchor.
    pub fn extend_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.comparing(cx) || self.finding(cx) {
            return;
        }
        let history = self.history.read(cx);
        let commits = history.commits().clone();
        let Some(shown) =
            history.selected_commit().and_then(|selected| commits.iter().position(|item| Arc::ptr_eq(item, selected)))
        else {
            return;
        };
        let Some(next) = step.from(Some(shown), commits.len(), &self.commits_scroll) else { return };
        self.click_commit(next, gpui::Modifiers::shift(), cx);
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

/// A button that runs `command_id` as a tab stop (not while the command cannot run).
fn command_stop(
    button: gpui::Stateful<gpui::Div>,
    focus: &FocusHandle,
    command_id: &'static str,
    window: &Window,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let enabled = command::command(command_id, cx).enabled;
    let press = move |window: &mut Window, cx: &mut gpui::App| {
        command::execute(command_id, window, cx);
    };
    focus_stop(button, focus, enabled, press, window, cx)
}

impl Render for HistoryTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.comparing(cx) {
            return probe_scope(cx.entity_id(), div().size_full().child(self.compare_pane.clone()));
        }
        if self.finding(cx) {
            return probe_scope(cx.entity_id(), div().size_full().child(self.find_pane.clone()));
        }
        let palette = *Palette::get(cx);
        // What updates a child entity first (the pickers, the filter), then what only reads.
        let branch_row = self.branch_row(&palette, window, cx);
        let only_row = self.only_row(&palette, window, cx);
        let header = self.commit_header(&palette, window, cx);
        let history_entity = self.history.clone();
        let history = history_entity.read(cx);
        let count = history.commits().len();
        let files_count = history.visible_files().len();
        let summary = history.summary().clone();
        let summary_tooltip = history.summary_tooltip().clone();
        let commits_state = state::state_overlay("commits-state", history.commits_state(), &palette, cx);
        let files_state = state::state_overlay("files-state", history.files_state(), &palette, cx);

        let search = search::search_box(&self.search, history, &palette, window, cx);
        let legend = search::marks_legend(history, &palette);
        let selection_bar = self.selection_bar(history, &palette, window, cx);

        let commit_list = uniform_list(
            "commits",
            count,
            cx.processor(|this: &mut HistoryTab, range: std::ops::Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                range.filter_map(|index| this.render_commit_row(index, framed, &palette, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.commits_scroll)
        .size_full();
        let files_list = uniform_list(
            "commit-files",
            files_count,
            cx.processor(|this: &mut HistoryTab, range: std::ops::Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.files_focus, window);
                let history = this.history.read(cx);
                let files = history.visible_files().clone();
                let shown = history.selected_file().cloned();
                let tooltips = !this.file_menu.read(cx).is_open();
                range
                    .filter_map(|index| {
                        let row = files.get(index)?;
                        let selected = shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, row));
                        let marks = (selected, framed);
                        Some(files::commit_file_row("file", index, files.len(), row, marks, tooltips, &palette, cx))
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
            .child(branch_row)
            .children(only_row)
            .child(search)
            .children(legend)
            .child(
                grow(div().relative().min_h(px(132.)).overflow_hidden(), 3.)
                    .id("commits-panel")
                    .a11y(A11y::list("Commits", count))
                    .child(kit::probe("history:commits-panel"))
                    .child(commit_list)
                    .children(commits_bar)
                    .children(commits_state),
            )
            .children(selection_bar)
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
                            .a11y(A11y::status(summary.clone(), LiveSetting::Polite))
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .tooltip(tip(summary_tooltip))
                            .child(summary),
                    )
                    .child(command_stop(
                        commit_list::pager_button(
                            "newer",
                            ic::CHEVRON_LEFT,
                            history_commands::NEWER_COMMITS,
                            &palette,
                            cx,
                        ),
                        &self.stops[0],
                        history_commands::NEWER_COMMITS,
                        window,
                        cx,
                    ))
                    .child(command_stop(
                        commit_list::pager_button(
                            "older",
                            ic::CHEVRON_RIGHT,
                            history_commands::OLDER_COMMITS,
                            &palette,
                            cx,
                        ),
                        &self.stops[1],
                        history_commands::OLDER_COMMITS,
                        window,
                        cx,
                    )),
            )
            .child(hline(palette.line))
            .child(header)
            .child(
                grow(div().relative().min_h(px(78.)).overflow_hidden(), 2.)
                    .id("files-panel")
                    .track_focus(&self.files_focus.clone().tab_stop(files_count > 0))
                    .a11y(A11y::list("Changed files", files_count))
                    .child(files_list)
                    .children(files_bar)
                    .children(files_state),
            )
            .child(self.commit_menu.clone())
            .child(self.file_menu.clone());
        probe_scope(cx.entity_id(), content)
    }
}
