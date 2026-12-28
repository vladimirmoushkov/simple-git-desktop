//! The page "Compare branches", which covers the History tab: the back button and Swap, the two branch pickers, the choice
//! of what to compare, the commits only one side has with their pager, and the changed files. New in the Rust edition; no
//! C# view. It reads the `CompareWorkflow` and owns the pickers, the filter, the two menus and the lists' scroll
//! positions; `HistoryTab` holds it and hands the keys on.

use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Render, Stateful, Styled, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use sgd_workspace::commands::history_commands;
use sgd_workspace::workflow::{CompareEvent, CompareSide, CompareView, CompareWorkflow, HistoryBranch};

use super::files::{FILE_MENU, FileRows, commit_file_row};
use super::state;
use crate::assets::MONO_FONT;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::{Button, ButtonKind, CommandMenu, DropItem, Dropdown, DropdownEvent, MenuEntry, focus_stop};
use crate::kit::{self, hline, ic, icon_button, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};
use crate::views::rows::{current_row_marks, grow, keyboard_in, selection_bar};
use crate::views::splitter::sidebar_width;
use crate::views::title_bar::layout::text_width;
use crate::views::{SelectionShown, redraw_on};

/// The menu of a commit of the page.
const COMMIT_MENU: &[MenuEntry] = &[MenuEntry::Command(history_commands::COPY_SHOWN_COMMIT_ID)];
const VIEWS: [(CompareView, &str); 3] = [
    (CompareView::Ahead, "compare:ahead"),
    (CompareView::Behind, "compare:behind"),
    (CompareView::Differences, "compare:differences"),
];
/// The labels "Compare" and "with" share one width, so the pickers line up.
const LABEL_WIDTH: f32 = 56.;

/// The branches and the sides of one filling of the pickers.
type Listed = (Arc<Vec<HistoryBranch>>, [Option<CompareSide>; 2]);

pub struct ComparePane {
    compare: Entity<CompareWorkflow>,
    pickers: [Entity<Dropdown>; 2],
    /// The branches and the sides that the pickers were filled with.
    listed: Option<Listed>,
    file_filter: Entity<TextInput>,
    commit_menu: Entity<CommandMenu>,
    file_menu: Entity<CommandMenu>,
    commits_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    selection_shown: SelectionShown,
    /// The window's focus handle of the lists (the sidebar column's): the commit list's.
    focus: FocusHandle,
    files_focus: FocusHandle,
    /// The three choices are one tab stop, in which Left and Right choose.
    choice: FocusHandle,
    /// Back, Swap, newer, older, Show all.
    stops: [FocusHandle; 5],
    /// The page was just opened: the list that the view shows takes the keyboard once the counts are there.
    take_focus: bool,
    _subscriptions: Vec<Subscription>,
}

impl ComparePane {
    pub fn new(
        compare: Entity<CompareWorkflow>,
        selection_shown: SelectionShown,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let pickers =
            [("compare-one", "Branch to compare"), ("compare-two", "Branch to compare with")].map(|(id, label)| {
                cx.new(|cx| Dropdown::new(id, label, cx).searchable("Find a branch").list_fits_rows().opens_on_enter())
            });
        let file_filter = cx.new(|cx| TextInput::new("Filter changed files", cx).label("Filter changed files"));
        let commit_menu = cx.new(|cx| CommandMenu::new("Commit actions", cx));
        let file_menu = cx.new(|cx| CommandMenu::new("File actions", cx));
        let (commits_state, files_state) = {
            let compare = compare.read(cx);
            (compare.commits_state().clone(), compare.files_state().clone())
        };
        let mut subscriptions = vec![
            redraw_on(&compare, cx),
            redraw_on(&commits_state, cx),
            redraw_on(&files_state, cx),
            cx.subscribe(&compare, |this, _, event: &CompareEvent, cx| match event {
                CompareEvent::PageChanged => {
                    this.take_focus = this.compare.read(cx).is_open();
                    cx.notify();
                }
                CompareEvent::CommitsApplied => {
                    let compare = this.compare.read(cx);
                    let at = compare
                        .selected_commit()
                        .and_then(|shown| compare.commits().iter().position(|item| Arc::ptr_eq(item, shown)));
                    begin_list(&this.commits_scroll, at);
                }
                CompareEvent::FilesApplied => {
                    let compare = this.compare.read(cx);
                    let at = compare
                        .selected_file()
                        .and_then(|shown| compare.visible_files().iter().position(|file| Arc::ptr_eq(file, shown)));
                    begin_list(&this.files_scroll, at);
                }
                _ => {}
            }),
            cx.subscribe(&file_filter, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.compare.update(cx, |compare, cx| compare.set_file_filter(&text, cx));
                }
                TextInputEvent::Cancel => input.update(cx, |input, cx| input.set_text("", cx)),
                TextInputEvent::Confirm => {}
            }),
            cx.observe(&compare, |this, compare, cx| {
                if compare.read(cx).file_filter().is_empty() && !this.file_filter.read(cx).is_empty() {
                    this.file_filter.update(cx, |input, cx| input.set_text("", cx));
                }
            }),
        ];
        for (index, picker) in pickers.iter().enumerate() {
            subscriptions.push(cx.subscribe(picker, move |this, _, event: &DropdownEvent, cx| {
                let DropdownEvent::Selected(key) = event;
                let first = index == 0;
                let side = this
                    .compare
                    .read(cx)
                    .branches_for(first)
                    .iter()
                    .find(|branch| &super::branch_row::branch_key(branch) == key)
                    .map(CompareSide::of);
                if let Some(side) = side {
                    this.compare.update(cx, |compare, cx| compare.set_side(first, side, cx));
                }
            }));
        }
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        let take_focus = compare.read(cx).is_open();
        ComparePane {
            compare,
            pickers,
            listed: None,
            file_filter,
            commit_menu,
            file_menu,
            commits_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            selection_shown,
            focus,
            files_focus: cx.focus_handle(),
            choice: cx.focus_handle().tab_stop(true),
            stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            take_focus,
            _subscriptions: subscriptions,
        }
    }

    /// Tab reaches the lists after this: the commits after the choice, and where there are none the files after their
    /// filter.
    pub fn list_anchor(&self, cx: &App) -> FocusHandle {
        match self.compare.read(cx).shows_commits() {
            true => self.choice.clone(),
            false => self.file_filter.read(cx).focus_handle(cx),
        }
    }

    /// The files have the keyboard. In Differences the sidebar's focus is theirs, too: there are no commits.
    pub fn files_focused(&self, window: &Window, cx: &App) -> bool {
        self.files_focus.is_focused(window) || !self.compare.read(cx).shows_commits() && self.focus.is_focused(window)
    }

    /// Up and down: the next or previous commit.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let compare = self.compare.read(cx);
        let commits = compare.commits().clone();
        if commits.is_empty() {
            return;
        }
        let current =
            compare.selected_commit().and_then(|selected| commits.iter().position(|item| Arc::ptr_eq(item, selected)));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, commits.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_commit(next, cx);
        self.commits_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    pub fn move_file_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let compare = self.compare.read(cx);
        let files = compare.visible_files().clone();
        if files.is_empty() {
            return;
        }
        let current =
            compare.selected_file().and_then(|selected| files.iter().position(|item| Arc::ptr_eq(item, selected)));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, files.len() as isize - 1) as usize,
            None => 0,
        };
        self.press_file(next, cx);
        self.files_scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    fn select_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.compare.read(cx).commits().get(index).cloned() else { return };
        self.selection_shown.mark();
        self.compare.update(cx, |compare, cx| compare.select_commit(Some(item), cx));
    }

    /// Esc, Backspace and Alt+Left go one step back; in the filter and in a menu the keys are theirs.
    pub fn handle_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        let (key, modifiers) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let none = !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform;
        if self.commit_menu.read(cx).is_open()
            || self.file_menu.read(cx).is_open()
            || self.pickers.iter().any(|picker| picker.read(cx).is_open())
            || self.file_filter.read(cx).focus_handle(cx).is_focused(window)
        {
            return false;
        }
        let back = match key {
            "escape" | "backspace" => none,
            "left" => modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift,
            _ => false,
        };
        if back {
            self.compare.update(cx, |compare, cx| compare.back(cx));
        }
        back
    }

    fn step_view(&mut self, delta: isize, cx: &mut Context<Self>) {
        let now = self.compare.read(cx).view();
        let at = VIEWS.iter().position(|(view, _)| *view == now).unwrap_or(0) as isize;
        let next = VIEWS[(at + delta).clamp(0, VIEWS.len() as isize - 1) as usize].0;
        self.compare.update(cx, |compare, cx| compare.set_view(next, cx));
    }

    /// The menu key and Shift+F10: the menu of the selected file or commit.
    pub fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let compare = self.compare.read(cx);
        let files = self.files_focused(window, cx);
        let index = if files {
            compare.selected_file().and_then(|shown| compare.visible_files().iter().position(|f| Arc::ptr_eq(f, shown)))
        } else {
            compare.selected_commit().and_then(|shown| compare.commits().iter().position(|c| Arc::ptr_eq(c, shown)))
        };
        let probe = if files { "compare-file" } else { "compare-commit" };
        let Some(bounds) =
            index.and_then(|index| crate::views::probe::UiBounds::of(cx).get(&format!("{probe}:{index}")))
        else {
            return false;
        };
        let at = gpui::point(bounds.left() + px(48.), bounds.center().y);
        let (menu, entries) = if files { (&self.file_menu, FILE_MENU) } else { (&self.commit_menu, COMMIT_MENU) };
        menu.update(cx, |menu, cx| menu.open_at(at, entries, window, cx));
        true
    }

    fn commit_right_press(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.select_commit(index, cx);
        self.commit_menu.update(cx, |menu, cx| menu.open_at(position, COMMIT_MENU, window, cx));
        window.prevent_default();
    }

    fn commit_row(
        &self,
        index: usize,
        framed: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let compare = self.compare.read(cx);
        let count = compare.commits().len();
        let row = compare.commits().get(index)?.clone();
        let selected = compare.selected_commit().is_some_and(|shown| Arc::ptr_eq(shown, &row));
        let palette = *palette;
        let hover = palette.row_hover;
        let tooltips = !self.commit_menu.read(cx).is_open();
        let age = div().id(("compare-age", index)).flex_none().tooltip(tip(row.absolute_date.clone()));
        Some(
            div()
                .id(("compare-commit", index))
                .a11y(A11y::option(row.accessible_name(), index, count, selected))
                .when(selected, |d| d.aria_active_descendant())
                .w_full()
                .h(px(46.))
                .py(px(1.))
                .px(px(4.))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| this.select_commit(index, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.commit_right_press(index, event.position, window, cx)
                    }),
                )
                .when(tooltips, |d| d.tooltip(tip(row.tooltip.clone())))
                .child(kit::probe(format!("compare-commit:{index}")))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(4.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.))
                        .when(selected, |d| d.bg(palette.row_selected))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                        .when(selected, |d| d.child(selection_bar(&palette)))
                        .when(selected, |d| d.children(current_row_marks(framed, &palette)))
                        .child(div().truncate().child(row.subject.clone()))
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
                                .child(age.child(row.relative_date.clone())),
                        ),
                ),
        )
    }

    /// The pickers' lists, when the branches or the sides are others than at the last drawing (a repository can have
    /// thousands of branches).
    fn fill_pickers(&mut self, cx: &mut Context<Self>) {
        let compare = self.compare.read(cx);
        let (branches, sides) = (compare.branches().clone(), compare.sides().clone());
        if self.listed.as_ref().is_some_and(|listed| Arc::ptr_eq(&listed.0, &branches) && listed.1 == sides) {
            return;
        }
        self.listed = Some((branches, sides));
        for (index, picker) in self.pickers.iter().enumerate() {
            let first = index == 0;
            let compare = self.compare.read(cx);
            let item = |branch: &HistoryBranch| {
                DropItem::new(super::branch_row::branch_key(branch), branch.name.clone())
                    .icon(Some(ic::BRANCH))
                    .detail(branch.has_caption().then(|| branch.caption()))
            };
            let mut items: Vec<DropItem> = compare.branches_for(first).iter().map(item).collect();
            let chosen = compare.side_branch(first).map(super::branch_row::branch_key);
            // (a side that is gone, or not read yet, is still named)
            let name = compare.side_name(first);
            let selected = chosen.or_else(|| {
                (!name.is_empty()).then(|| {
                    items.push(DropItem::new(name.clone(), name.clone()).icon(Some(ic::BRANCH)));
                    name.into()
                })
            });
            picker.update(cx, |picker, cx| picker.sync(&items, selected.as_ref(), !items.is_empty(), cx));
        }
    }

    /// "Compare [branch ▾]" and "with [branch ▾]".
    fn picker_rows(&mut self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        self.fill_pickers(cx);
        let rows = [(0, "Compare", "compare:one"), (1, "with", "compare:two")].map(|(index, label, probe)| {
            let tooltip = self.compare.read(cx).side_name(index == 0);
            let picker = self.pickers[index].clone();
            let open = picker.read(cx).is_open();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .w(px(LABEL_WIDTH))
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(crate::controls::a11y::text(label, label)),
                )
                .child(
                    div()
                        .id(probe)
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .child(kit::probe(probe))
                        .when(!open && !tooltip.is_empty(), |d| d.tooltip(tip(tooltip)))
                        .child(picker),
                )
        });
        div().flex_none().flex().flex_col().gap(px(4.)).ml(px(12.)).mr(px(8.)).children(rows)
    }

    fn choice_group(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let compare = self.compare.read(cx);
        let now = compare.view();
        let ringed = keyboard_in(&self.choice, window);
        let labels = VIEWS.map(|(view, _)| compare.choice_label(view));
        let (text_size, padding) = choice_size(window, &labels, f32::from(sidebar_width(cx)) - 20.);
        let segments: Vec<_> = VIEWS
            .into_iter()
            .map(|(view, probe)| {
                let checked = view == now;
                let label = compare.choice_label(view);
                let tooltip = compare.choice_tooltip(view);
                div()
                    .id(probe)
                    .a11y(A11y::radio(label.clone(), checked))
                    .relative()
                    .h(px(24.))
                    .px(px(padding))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_size(px(text_size))
                    .text_color(if checked { palette.accent } else { palette.text_muted })
                    .when(checked, |d| d.bg(palette.surface_bg))
                    .when(!checked, |d| d.hover(|s| s.bg(palette.row_hover)))
                    .when(checked && ringed, |d| {
                        d.child(
                            div()
                                .absolute()
                                .size_full()
                                .top_0()
                                .left_0()
                                .rounded(px(4.))
                                .border(px(1.5))
                                .border_color(palette.focus_ring)
                                .child(kit::probe("button:focus-ring")),
                        )
                    })
                    .child(kit::probe(probe))
                    .when(!tooltip.is_empty(), |d| d.tooltip(tip(tooltip)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.compare.update(cx, |compare, cx| compare.set_view(view, cx));
                    }))
            })
            .collect();
        div().flex_none().flex().ml(px(12.)).mr(px(8.)).my(px(4.)).child(
            div()
                .id("compare-choice")
                .a11y(A11y::group("What to compare"))
                .track_focus(&self.choice)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    let delta = match event.keystroke.key.as_str() {
                        "left" if !event.keystroke.modifiers.modified() => -1,
                        "right" if !event.keystroke.modifiers.modified() => 1,
                        _ => return,
                    };
                    cx.stop_propagation();
                    this.step_view(delta, cx);
                }))
                .flex()
                .flex_row()
                // (a font that is wider still: a second line, not beyond the column)
                .flex_wrap()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(6.))
                .bg(palette.panel_alt_bg)
                .children(segments),
        )
    }

    /// The back button, the title and Swap.
    fn title_row(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> Div {
        let workflow = self.compare.clone();
        let back = icon_button(
            "compare-back",
            ic::CHEVRON_LEFT,
            14.,
            24.,
            palette.text_muted,
            palette.row_hover,
            palette.text,
            4.,
        )
        .relative()
        .child(kit::probe("compare:back"))
        .a11y(A11y::button("Back to History"))
        .tooltip(tip("Back to History"))
        .on_click({
            let workflow = workflow.clone();
            move |_, _, cx| workflow.update(cx, |compare, cx| compare.close(cx))
        });
        let press = {
            let workflow = workflow.clone();
            move |_: &mut Window, cx: &mut gpui::App| workflow.update(cx, |compare, cx| compare.close(cx))
        };
        let can_swap = self.compare.read(cx).sides()[1].is_some();
        div()
            .flex_none()
            .h(px(36.))
            .ml(px(6.))
            .mr(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(focus_stop(back, &self.stops[0], true, press, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(crate::controls::a11y::text("compare-title", "Compare branches")),
            )
            .child(
                div()
                    .id("compare-swap")
                    .relative()
                    .child(kit::probe("compare:swap"))
                    .tooltip(tip("Swap the two branches"))
                    .child(
                        Button::new("compare-swap-button", "Swap")
                            .kind(ButtonKind::Secondary)
                            .focus(&self.stops[1])
                            .enabled(can_swap)
                            .on_press(move |_, cx| workflow.update(cx, |compare, cx| compare.swap(cx))),
                    ),
            )
    }

    fn pager(&self, palette: &Palette, window: &Window, cx: &mut Context<Self>) -> Div {
        let compare = self.compare.read(cx);
        let text = compare.pager_text();
        let pages = [
            ("compare-newer", ic::CHEVRON_LEFT, "Newer commits", compare.can_go_newer(), true),
            ("compare-older", ic::CHEVRON_RIGHT, "Older commits", compare.can_go_older(), false),
        ];
        let mut bar = div().flex_none().h(px(28.)).ml(px(12.)).mr(px(6.)).flex().flex_row().items_center().child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child(crate::controls::a11y::text("compare-pager", text)),
        );
        for (place, (id, glyph, name, enabled, newer)) in pages.into_iter().enumerate() {
            let color = if enabled { palette.text_muted } else { palette.text_disabled };
            let workflow = self.compare.clone();
            let turn = move |cx: &mut gpui::App| {
                workflow.update(cx, |compare, cx| if newer { compare.newer_page(cx) } else { compare.older_page(cx) })
            };
            let button = icon_button(id, glyph, 14., 22., color, palette.row_hover, palette.text, 4.)
                .relative()
                .child(kit::probe(id))
                .a11y(A11y::button(name).disabled(!enabled))
                .tooltip(tip(name))
                .when(!enabled, |d| d.cursor_default())
                .on_click({
                    let turn = turn.clone();
                    move |_, _, cx| turn(cx)
                });
            let press = move |_: &mut Window, cx: &mut gpui::App| turn(cx);
            bar = bar.child(focus_stop(button, &self.stops[2 + place], enabled, press, window, cx));
        }
        bar
    }

    fn files_header(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let compare = self.compare.read(cx);
        let summary = compare.files_summary().clone();
        let tooltip = compare.files_summary_tooltip();
        let show_all = compare.selected_commit().is_some();
        let workflow = self.compare.clone();
        div()
            .flex_none()
            .h(px(26.))
            .ml(px(12.))
            .mr(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("compare-files-summary")
                    .a11y(A11y::status(summary.clone(), LiveSetting::Polite))
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .when(!summary.is_empty(), |d| d.tooltip(tip(tooltip)))
                    .child(summary),
            )
            .when(show_all, |d| {
                d.child(
                    div()
                        .id("compare-show-all")
                        .relative()
                        .child(kit::probe("compare:show-all"))
                        .tooltip(tip("Show all files again"))
                        .child(
                            Button::new("compare-show-all-button", "Show all")
                                .kind(ButtonKind::Secondary)
                                .focus(&self.stops[4])
                                .on_press(move |_, cx| {
                                    workflow.update(cx, |compare, cx| compare.select_commit(None, cx))
                                }),
                        ),
                )
            })
    }
}

/// A new list begins at its top, or where the selected row `at` is in sight.
fn begin_list(scroll: &UniformListScrollHandle, at: Option<usize>) {
    match at {
        Some(at) if at > 0 => scroll.scroll_to_item(at, gpui::ScrollStrategy::Nearest),
        _ => scroll.scroll_to_item(0, gpui::ScrollStrategy::Top),
    }
}

/// The text size of the three choices and the padding beside it: smaller where they would not fit into `room`, as with
/// thousands of commits on both sides in the narrowest sidebar.
fn choice_size(window: &Window, labels: &[String; 3], room: f32) -> (f32, f32) {
    let width = |size: f32, padding: f32| {
        // (two gaps and the frame's own padding, 2 px each)
        let texts = labels.iter().map(|label| text_width(window, label, size, gpui::FontWeight::NORMAL) + 2. * padding);
        texts.sum::<f32>() + 8.
    };
    if width(12., 6.) <= room { (12., 6.) } else { (11., 4.) }
}

impl FileRows for ComparePane {
    fn press_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let compare = self.compare.read(cx);
        let Some(file) = compare.visible_files().get(index).cloned() else { return };
        if compare.selected_file().is_some_and(|selected| Arc::ptr_eq(selected, &file)) {
            return;
        }
        self.selection_shown.mark();
        self.compare.update(cx, |compare, cx| compare.select_file(Some(file), cx));
    }

    fn files_focus(&self) -> &FocusHandle {
        &self.files_focus
    }

    fn file_menu(&self) -> &Entity<CommandMenu> {
        &self.file_menu
    }
}

impl Render for ComparePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        // What updates a child entity first (the pickers, the filter), then what only reads.
        let pickers = self.picker_rows(&palette, cx);
        let can_filter = self.compare.read(cx).can_filter_files();
        self.file_filter.update(cx, |input, cx| input.set_disabled(!can_filter, cx));
        let title = self.title_row(&palette, window, cx);
        let choice = self.choice_group(&palette, window, cx);
        let compare = self.compare.read(cx);
        let shows_commits = compare.shows_commits();
        let (commit_count, file_count) = (compare.commits().len(), compare.visible_files().len());
        let summary = compare.summary().clone();
        let notes = compare.notes();
        let compared = compare.counts().is_some();
        let needs_second = compare.needs_second();
        let commits_state = state::state_overlay("compare-commits-state", compare.commits_state(), &palette, cx);
        let files_state = state::state_overlay("compare-files-state", compare.files_state(), &palette, cx);
        // Opening puts the keyboard in the list the view shows, or in the second picker while there is nothing to show.
        if self.take_focus && (compared || needs_second) {
            self.take_focus = false;
            let handle = match needs_second {
                true => self.pickers[1].read(cx).focus_handle(cx),
                false => self.focus.clone(),
            };
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }

        let commit_list = uniform_list(
            "compare-commits",
            commit_count,
            cx.processor(|this: &mut ComparePane, range: std::ops::Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let framed = keyboard_in(&this.focus, window);
                range.filter_map(|index| this.commit_row(index, framed, &palette, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.commits_scroll)
        .size_full();
        let files_list = uniform_list(
            "compare-files",
            file_count,
            cx.processor(|this: &mut ComparePane, range: std::ops::Range<usize>, window, cx| {
                let palette = *Palette::get(cx);
                let compare = this.compare.read(cx);
                let framed = keyboard_in(&this.files_focus, window)
                    || !compare.shows_commits() && keyboard_in(&this.focus, window);
                let files = compare.visible_files().clone();
                let shown = compare.selected_file().cloned();
                let tooltips = !this.file_menu.read(cx).is_open();
                range
                    .filter_map(|index| {
                        let row = files.get(index)?;
                        let selected = shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, row));
                        let marks = (selected, framed);
                        Some(commit_file_row("compare-file", index, files.len(), row, marks, tooltips, &palette, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.files_scroll)
        .size_full();
        let commits_bar = kit::scrollbar(&self.commits_scroll, &palette);
        let files_bar = kit::scrollbar(&self.files_scroll, &palette);
        let filter = field_frame(&self.file_filter, Some(ic::FILTER), window, cx).when(!can_filter, |d| d.opacity(0.6));

        let commits = shows_commits.then(|| {
            div()
                .flex_1()
                .min_h(px(132.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_hidden()
                        .id("compare-commits-panel")
                        .a11y(A11y::list("Commits only on one branch", commit_count))
                        .child(kit::probe("compare:commits-panel"))
                        .child(commit_list)
                        .children(commits_bar)
                        .children(commits_state),
                )
                .child(self.pager(&palette, window, cx))
                .child(hline(palette.line))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(title)
            .child(pickers)
            .child(choice)
            .child(
                div()
                    .id("compare-summary")
                    .a11y(A11y::status(summary.clone(), LiveSetting::Polite))
                    .flex_none()
                    .h(px(20.))
                    .ml(px(12.))
                    .mr(px(8.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .when(!summary.is_empty(), |d| d.tooltip(tip(summary.clone())))
                    .child(summary),
            )
            .children(commits.map(|commits| grow(commits, 3.)))
            .child(self.files_header(&palette, cx))
            .child(div().flex_none().ml(px(12.)).mr(px(8.)).mb(px(4.)).child(filter))
            .child(
                grow(div().relative().min_h(px(78.)).overflow_hidden(), 2.)
                    .id("compare-files-panel")
                    .track_focus(&self.files_focus.clone().tab_stop(shows_commits && file_count > 0))
                    .a11y(A11y::list("Changed files", file_count))
                    .child(kit::probe("compare:files-panel"))
                    .child(files_list)
                    .children(files_bar)
                    .children(files_state),
            )
            .children(notes.into_iter().map(|note| {
                div()
                    .flex_none()
                    .min_h(px(18.))
                    .ml(px(12.))
                    .mr(px(8.))
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(crate::controls::a11y::text(note, note))
            }))
            .child(self.commit_menu.clone())
            .child(self.file_menu.clone())
    }
}
