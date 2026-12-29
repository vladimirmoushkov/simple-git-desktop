//! The Changes tab: the two lists, the conflict tools, the Submodules and stash rows and the composer, top to bottom;
//! the stash pane or the Submodules list in place of the lists while open. Port of the `ChangesPane` grid in
//! `Views/Sidebar.axaml`. Owner: agent B, except the stash and submodules modules (agent C).
//!
//! | C# | Rust |
//! | --- | --- |
//! | `Sidebar.axaml`'s `ChangesPane` grid | `mod.rs` |
//! | `ChangesView.axaml` (the lists, the rows, conflict rows) | `lists.rs` |
//! | `Sidebar.axaml`'s `ConflictTools` and `CherryPickNote` | `conflicts.rs` |
//! | `ComposerView.axaml` | `composer.rs` |
//! | `ComposerView.axaml`'s identity chip flyout | `identity_picker.rs` |
//! | `ComposerView.axaml`'s `CommitButton` | `commit_button.rs` |
//! | `Sidebar.axaml`'s `StashRow`, `StashView.axaml` | `views::stash` |
//! | `Sidebar.axaml`'s `SubmodulesRow`, `SubmodulesView.axaml` | `views::submodules` |
//!
//! An entity embedded as a cached area (`views::area`): it reads the `ChangesWorkflow`, the controller's stash
//! workflow and the shell's identity, and draws again only when one of them changes, not on every frame of the diff.
//! It owns the lists' scroll positions; the window forwards Up and Down to `move_selection` and the bench's scrolls
//! to `scroll_into_view`.

mod commit_button;
mod composer;
mod conflicts;
mod identity_picker;
mod lists;
#[cfg(any(test, feature = "selfcheck"))]
mod tests;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, CursorStyle, DragMoveEvent, Entity, EntityId, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement, Render, StatefulInteractiveElement as _, Styled, Subscription, UniformListScrollHandle,
    Window, div, px,
};
use sgd_workspace::shell::ShellViewModel;
use sgd_workspace::workflow::{
    ChangeSection, ChangeSelection, ChangesWorkflow, CherryPickBanner, FileItem, StashNavigation, StashPage,
    WorkspaceController, WorkspaceView,
};

use self::composer::ComposerView;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::menu::CommandMenu;
use crate::palette::Palette;
use crate::views::probe::probe_scope;
use crate::views::rows::{Step, state_message, state_overlay};
use crate::views::stash::stash_pane::StashPane;
use crate::views::stash::stash_row::stash_row;
use crate::views::submodules::submodules_pane::SubmodulesPane;
use crate::views::submodules::submodules_row::submodules_row;
use crate::views::{SelectionShown, redraw_on};

/// A bounds probe with explicit insets: an absolute child without them sits where the flow would put it, which in a
/// block or after other children is not the parent's corner.
pub(super) fn corner_probe(id: impl Into<gpui::SharedString>) -> impl IntoElement {
    div().absolute().top_0().left_0().size_full().child(crate::kit::probe(id))
}

/// An invisible child that keeps its parent's height in `height`. When a frame gives another height than the one it was
/// drawn for, `view` is drawn once more: nothing else may come that would do it.
fn measure(height: &Rc<Cell<f32>>, view: EntityId) -> impl IntoElement {
    let height = height.clone();
    gpui::canvas(
        move |bounds, window, cx| {
            let now = f32::from(bounds.size.height);
            if (now - height.replace(now)).abs() > 0.5 {
                window.defer(cx, move |_, cx| cx.notify(view));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The sections' splitter being dragged.
struct SplitDrag;

struct SplitGhost;

impl Render for SplitGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// What is selected, by name: a reading may make new items for the same files.
type SelectedPaths = (ChangeSection, Vec<String>);

/// The splitter's part of the height that the two sections share (`measure`).
const SPLITTER: f32 = 7.;
/// A section never gets less than this (C#: the rows' `MinHeight` while both show).
const SECTION_MIN: f32 = 80.;
/// Under this height of the pane (the minimum window, above all with a band over it) the conflict tools stand two to a
/// row, to leave the lists their room.
const SHORT_PANE: f32 = 600.;

pub struct ChangesTab {
    shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    changes: Entity<ChangesWorkflow>,
    cherry_pick: Entity<CherryPickBanner>,
    /// The window's focus handle of the lists (the root owns it, docs/RUST.md "Focus and keys").
    focus: FocusHandle,
    unstaged_scroll: UniformListScrollHandle,
    /// What was selected when the file menu opened, while it is open.
    menu_for: Option<SelectedPaths>,
    staged_scroll: UniformListScrollHandle,
    selection_shown: SelectionShown,
    /// The row a Shift range starts from (Avalonia's anchor).
    anchor: Option<Arc<FileItem>>,
    /// The shared file menu and the sections' More menus.
    menu: Entity<CommandMenu>,
    composer: Entity<ComposerView>,
    /// The share of the Unstaged section the user dragged the splitter to (C#: `_userSplit`).
    user_share: Option<f32>,
    /// The heights the last frame gave the sections, to choose their shares (C#: `UpdateSections`), and the pane.
    sections_height: Rc<Cell<f32>>,
    pane_height: Rc<Cell<f32>>,
    short_pane: bool,
    focus_watched: bool,
    /// The row under the pointer: its action shows.
    hovered: Option<(ChangeSection, usize)>,
    /// In place of the lists while open (agent C).
    stash_pane: Entity<StashPane>,
    /// The conflict tools' buttons, each a tab stop.
    conflict_stops: [FocusHandle; 4],
    /// The + and ... of the Unstaged header, then of the Staged one.
    header_stops: [FocusHandle; 4],
    submodules_pane: Entity<SubmodulesPane>,
    /// The stash row's and the Submodules row's focus (C#: they are buttons, so tab stops).
    stash_row_focus: FocusHandle,
    submodules_row_focus: FocusHandle,
    /// The stash page and whether the Submodules list was open when the tab last rendered: a change moves the
    /// keyboard focus with the pane (C#: `Sidebar.OnStashPageChanged`, `OnSubmodulesPageChanged`).
    panes_seen: (StashPage, bool),
    _subscriptions: Vec<Subscription>,
}

impl ChangesTab {
    pub fn new(
        shell: Entity<ShellViewModel>,
        controller: Entity<WorkspaceController>,
        changes: Entity<ChangesWorkflow>,
        selection_shown: SelectionShown,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let (stashes, list_state) = (controller.read(cx).stashes().clone(), changes.read(cx).list_state().clone());
        let composer_model = shell.read(cx).composer().clone();
        let cherry_pick = shell.read(cx).cherry_pick().clone();
        let commands = shell.read(cx).commands().clone();
        let menu = cx.new(|cx| CommandMenu::new("Files", cx));
        let composer = cx.new(|cx| ComposerView::new(&shell, cx));
        let submodule_list = controller.read(cx).submodule_list().clone();
        let subscriptions = vec![
            redraw_on(&shell, cx),
            redraw_on(&composer_model, cx),
            redraw_on(&controller, cx),
            redraw_on(&changes, cx),
            redraw_on(&list_state, cx),
            redraw_on(&stashes, cx),
            redraw_on(&cherry_pick, cx),
            redraw_on(&commands, cx),
            redraw_on(&menu, cx),
            redraw_on(&submodule_list, cx),
        ];
        let stash_pane = cx.new(|cx| StashPane::new(stashes.clone(), focus.clone(), cx));
        let submodule_actions = shell.read(cx).submodule_actions().clone();
        let submodules_pane = cx.new(|cx| SubmodulesPane::new(submodule_list, submodule_actions, focus.clone(), cx));
        ChangesTab {
            stash_pane,
            conflict_stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            header_stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            submodules_pane,
            stash_row_focus: cx.focus_handle().tab_stop(true),
            submodules_row_focus: cx.focus_handle().tab_stop(true),
            panes_seen: (StashPage::None, false),
            shell,
            controller,
            changes,
            cherry_pick,
            focus,
            unstaged_scroll: UniformListScrollHandle::new(),
            menu_for: None,
            staged_scroll: UniformListScrollHandle::new(),
            selection_shown,
            anchor: None,
            menu,
            composer,
            user_share: None,
            sections_height: Rc::default(),
            pane_height: Rc::default(),
            short_pane: false,
            focus_watched: false,
            hovered: None,
            _subscriptions: subscriptions,
        }
    }

    /// The entries of the open file or section menu (label, enabled), empty when none is open (tests).
    pub fn menu_items(&self, cx: &gpui::App) -> Vec<(String, bool)> {
        self.menu.read(cx).items().into_iter().map(|item| (item.label.to_string(), item.enabled)).collect()
    }

    /// The shared file and section menu (tests choose its items).
    pub fn menu(&self) -> &Entity<CommandMenu> {
        &self.menu
    }

    /// The entries of the open identity picker (tests).
    pub fn picker_items(&self, cx: &gpui::App) -> Vec<(String, bool)> {
        self.composer
            .read(cx)
            .picker()
            .read(cx)
            .items()
            .into_iter()
            .map(|item| (item.label.to_string(), item.enabled))
            .collect()
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_1().min_h(px(0.)).w_full()
    }

    /// A click on a row: selects it alone.
    pub fn select_file(&mut self, section: ChangeSection, index: usize, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let Some(item) = changes.list_of(section).get(index).cloned() else { return };
        self.anchor = Some(item.clone());
        if changes.selected().is_some_and(|selected| Arc::ptr_eq(selected, &item)) && changes.selection().count() == 1 {
            return;
        }
        self.selection_shown.mark();
        self.changes.update(cx, |changes, cx| changes.set_selection(ChangeSelection::single(Some(&item)), cx));
    }

    pub fn select_first_conflict(&mut self, cx: &mut Context<Self>) {
        // (a file in conflict is in the unstaged list, whatever is staged of it)
        if let Some(index) = self.changes.read(cx).unstaged().iter().position(|item| item.is_conflict()) {
            self.select_file(ChangeSection::Unstaged, index, cx);
            self.scroll_into_view(ChangeSection::Unstaged, index, cx);
        }
    }

    /// Esc, Backspace, Alt+Left and Enter belong to the stash pane or the Submodules list while one is open (the
    /// window's root owns the keyboard focus of the lists, so it forwards the keys; C#: the panes' own handlers).
    /// False when no pane is open or the key is not theirs.
    pub fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if self.stash_pane.read(cx).is_shown(cx) {
            return self.stash_pane.update(cx, |pane, cx| pane.on_key(event, cx));
        }
        if self.submodules_pane.read(cx).is_shown(cx) {
            return self.submodules_pane.update(cx, |pane, cx| pane.on_key(event, cx));
        }
        false
    }

    /// The stash pane or the Submodules list stands in the place of the two lists.
    pub fn lists_covered(&self, cx: &App) -> bool {
        self.stash_pane.read(cx).is_shown(cx) || self.submodules_pane.read(cx).is_shown(cx)
    }

    /// Where Tab reaches the lists of the shown pane (`Workspace::on_next_tab_stop`): after a button of its header.
    /// The Changes lists stand under the first header that is shown: after its ....
    pub fn list_anchor(&self, cx: &App) -> Option<FocusHandle> {
        if self.stash_pane.read(cx).is_shown(cx) {
            Some(self.stash_pane.read(cx).list_anchor(cx))
        } else if self.submodules_pane.read(cx).is_shown(cx) {
            Some(self.submodules_pane.read(cx).list_anchor())
        } else {
            let changes = self.changes.read(cx);
            let section = if !changes.unstaged().is_empty() {
                0
            } else if !changes.staged().is_empty() {
                1
            } else {
                return None;
            };
            Some(self.header_stops[section * 2 + 1].clone())
        }
    }

    /// Up and Down go through both lists; Home, End and the page keys keep to the one they are pressed in. (In the stash
    /// pane or the Submodules list while one is open: in that list.)
    pub fn move_selection(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.stash_pane.read(cx).is_shown(cx) {
            self.stash_pane.update(cx, |pane, cx| pane.move_selection(step, cx));
            return;
        }
        if self.submodules_pane.read(cx).is_shown(cx) {
            self.submodules_pane.update(cx, |pane, cx| pane.move_selection(step, cx));
            return;
        }
        let changes = self.changes.read(cx);
        let (unstaged, staged) = (changes.unstaged().clone(), changes.staged().clone());
        let current = changes.selected().and_then(|selected| match changes.selection().section() {
            ChangeSection::Unstaged => unstaged.iter().position(|item| Arc::ptr_eq(item, selected)),
            ChangeSection::Staged => {
                staged.iter().position(|item| Arc::ptr_eq(item, selected)).map(|i| unstaged.len() + i)
            }
        });
        let row = |at: usize| match at.checked_sub(unstaged.len()) {
            None => (ChangeSection::Unstaged, at),
            Some(at) => (ChangeSection::Staged, at),
        };
        let next = match (step, current) {
            (Step::Pages(_) | Step::First | Step::Last, Some(current)) => {
                let (section, index) = row(current);
                let count = changes.list_of(section).len();
                step.from(Some(index), count, self.scroll_handle(section)).map(|index| (section, index))
            }
            _ => step.from(current, unstaged.len() + staged.len(), &self.unstaged_scroll).map(row),
        };
        let Some((section, index)) = next else { return };
        self.select_file(section, index, cx);
        self.scroll_handle(section).scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Scrolls a list so its row `index` is drawn (C#: `ListBox.ScrollIntoView`).
    pub fn scroll_into_view(&mut self, section: ChangeSection, index: usize, cx: &mut Context<Self>) {
        self.scroll_handle(section).scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    fn scroll_handle(&self, section: ChangeSection) -> &UniformListScrollHandle {
        match section {
            ChangeSection::Unstaged => &self.unstaged_scroll,
            ChangeSection::Staged => &self.staged_scroll,
        }
    }

    /// The shares of the two sections (C#: `UpdateSections`): until the user drags the splitter, a section that fits
    /// takes its natural height and the other the rest (the staged files stay visible when they are few); when
    /// neither fits they share by size (30 % to 70 %).
    fn shares(&self, unstaged: usize, staged: usize) -> f32 {
        if let Some(share) = self.user_share {
            return share;
        }
        const HEADER: f32 = 32.;
        const ROW: f32 = 26.;
        let available = self.sections_height.get() - SPLITTER;
        let by_count = (unstaged as f32 / (unstaged + staged).max(1) as f32).clamp(0.3, 0.7);
        let unstaged_height = HEADER + unstaged as f32 * ROW;
        let staged_height = HEADER + staged as f32 * ROW;
        let share = if available <= 0. {
            by_count
        } else if unstaged_height + staged_height <= available {
            unstaged_height / available
        } else if staged_height <= available * 0.45 {
            1. - staged_height / available
        } else if unstaged_height <= available * 0.55 {
            unstaged_height / available
        } else {
            by_count
        };
        // In a short window the unstaged files keep four rows, whatever is staged.
        let four_rows = (HEADER + unstaged.min(4) as f32 * ROW) / available.max(1.);
        let share = if self.short_pane { share.max(four_rows) } else { share };
        share.clamp(0.15, 0.85)
    }

    /// The stash pane or the Submodules list opened, moved or closed: keyboard focus goes with it when it was in the
    /// sidebar (C#: `Sidebar.OnStashPageChanged` and `OnSubmodulesPageChanged`). The lists are the window's sidebar
    /// handle, so an opened pane takes focus there (the row that was pressed has left the tree); a pane closed with Back
    /// (the Submodules list: any way) returns to its row, otherwise focus goes to the Changes lists, or to the stash row
    /// when there are no changes.
    fn follow_pane_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let stashes = controller.stashes().read(cx);
        let now = (stashes.page(), controller.submodule_list().read(cx).is_open());
        let how = stashes.last_navigation();
        let before = std::mem::replace(&mut self.panes_seen, now);
        // A dialog (Delete, Apply) or another place has the focus: leave it.
        let follow = self.focus.contains_focused(window, cx) || window.focused(cx).is_none();
        if before == now || !follow || controller.view() != WorkspaceView::Changes {
            return;
        }
        let stash_closed = before.0 != StashPage::None && now.0 == StashPage::None;
        let submodules_closed = before.1 && !now.1;
        cx.defer_in(window, move |this, window, cx| {
            let controller = this.controller.read(cx);
            let has_stashes = controller.stashes().read(cx).has_stashes();
            let has_submodules = controller.submodule_list().read(cx).has_submodules();
            let has_changes = {
                let changes = this.changes.read(cx);
                changes.has_unstaged() || changes.has_staged()
            };
            let target = if now.0 != StashPage::None || now.1 {
                this.focus.clone()
            } else if submodules_closed && has_submodules {
                this.submodules_row_focus.clone()
            } else if has_stashes && ((stash_closed && how == Some(StashNavigation::Back)) || !has_changes) {
                // After Back, or with no change to land on, the stash row (C#: `StashRow.Focus`, `FocusChanges`).
                this.stash_row_focus.clone()
            } else {
                this.focus.clone()
            };
            window.focus(&target, cx);
        });
    }

    /// The window's focus moves in and out of the lists: the selected rows change their tint (C#: `:focus-within`).
    fn watch_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_watched {
            return;
        }
        self.focus_watched = true;
        let focus = self.focus.clone();
        self._subscriptions.push(cx.on_focus_in(&focus, window, |_, _, cx| cx.notify()));
        self._subscriptions.push(cx.on_focus_out(&focus, window, |_, _, _, cx| cx.notify()));
    }
}

impl Render for ChangesTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_focus(window, cx);
        self.follow_pane_focus(window, cx);
        self.close_the_menu_of_another_selection(window, cx);
        let palette = *Palette::get(cx);
        let changes = self.changes.read(cx);
        let has_unstaged = changes.has_unstaged();
        let has_staged = changes.has_staged();
        let (unstaged_count, staged_count) = (changes.unstaged().len(), changes.staged().len());
        let list_state = state_message(changes.list_state(), cx);
        let stashes = self.controller.read(cx).stashes().clone();
        let submodule_list = self.controller.read(cx).submodule_list().clone();

        // The stash pane or the Submodules list replace the lists while open (C#: the sidebar's `Panel`).
        let replaced = if self.stash_pane.read(cx).is_shown(cx) {
            Some(self.stash_pane.clone().into_any_element())
        } else if self.submodules_pane.read(cx).is_shown(cx) {
            Some(self.submodules_pane.clone().into_any_element())
        } else {
            None
        };
        if let Some(pane) = replaced {
            return probe_scope(cx.entity_id(), div().size_full().child(pane));
        }
        let pane = self.pane_height.get();
        let short = pane > 0. && pane < SHORT_PANE;
        if short != self.short_pane {
            self.short_pane = short;
            self.composer.update(cx, |composer, cx| composer.set_short_pane(short, cx));
        }
        let both = has_unstaged && has_staged;
        let share = if both { self.shares(unstaged_count, staged_count) } else { 1. };
        // Never more than half the room there is: a section that asks for more would be drawn over what is under it.
        let min = if both { SECTION_MIN.min(((self.sections_height.get() - SPLITTER) / 2.).max(0.)) } else { 0. };
        let unstaged_section =
            has_unstaged.then(|| self.render_section(ChangeSection::Unstaged, share, min, &palette, window, cx));
        let staged_section = has_staged.then(|| {
            self.render_section(ChangeSection::Staged, if both { 1. - share } else { 1. }, min, &palette, window, cx)
        });
        let splitter = both.then(|| {
            div()
                .id("sections-splitter")
                .a11y(A11y::new(gpui::accesskit::Role::Splitter, "Resize the Unstaged and Staged sections"))
                .flex_none()
                .h(px(SPLITTER))
                .w_full()
                .cursor(CursorStyle::ResizeUpDown)
                .hover({
                    let line = palette.line;
                    move |s| s.bg(line)
                })
                .tooltip(crate::kit::tip("Drag to resize the Unstaged and Staged sections"))
                .child(corner_probe("changes:splitter"))
                .on_drag(SplitDrag, |_, _, _, cx| cx.new(|_| SplitGhost))
        });

        probe_scope(
            cx.entity_id(),
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .child(corner_probe("changes:pane"))
                .child(measure(&self.pane_height, cx.entity_id()))
                .child(
                    div()
                        .id("changes-sections")
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(corner_probe("changes:sections"))
                        .child(measure(&self.sections_height, cx.entity_id()))
                        .on_drag_move(cx.listener(|this, event: &DragMoveEvent<SplitDrag>, _, cx| {
                            let bounds = event.bounds;
                            let available = f32::from(bounds.size.height) - SPLITTER;
                            if available <= 2. * SECTION_MIN {
                                return;
                            }
                            let y = f32::from(event.event.position.y - bounds.origin.y) - SPLITTER / 2.;
                            let share = (y.clamp(SECTION_MIN, available - SECTION_MIN)) / available;
                            this.user_share = Some(share);
                            cx.notify();
                        }))
                        .children(unstaged_section)
                        .children(splitter)
                        .children(staged_section)
                        .children(list_state.map(|text| state_overlay(text, &palette))),
                )
                // C#: the `ChangesPane` grid's rows: conflict tools, cherry-pick note, Submodules row, stash row,
                // composer.
                .children(conflicts::conflict_tools(
                    &self.changes,
                    &self.cherry_pick,
                    &self.conflict_stops,
                    short,
                    window,
                    &palette,
                    cx,
                ))
                .children(conflicts::cherry_pick_note(&self.cherry_pick, &palette, cx))
                .children(submodules_row(&submodule_list, &self.submodules_row_focus, &palette, window, cx))
                .children(stash_row(&stashes, &self.stash_row_focus, &palette, window, cx))
                .child(self.composer.clone())
                .child(self.menu.clone()),
        )
    }
}
