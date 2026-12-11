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

use std::sync::Arc;

use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px,
};
use sgd_workspace::shell::ShellViewModel;
use sgd_workspace::workflow::{ChangeSection, ChangeSelection, ChangesWorkflow, WorkspaceController};

use crate::palette::Palette;
use crate::views::probe::probe_scope;
use crate::views::rows::{state_message, state_overlay};
use crate::views::stash::stash_pane::StashPane;
use crate::views::submodules::submodules_pane::SubmodulesPane;
use crate::views::submodules::submodules_row::submodules_row;
use crate::views::{SelectionShown, redraw_on};

pub struct ChangesTab {
    shell: Entity<ShellViewModel>,
    controller: Entity<WorkspaceController>,
    changes: Entity<ChangesWorkflow>,
    unstaged_scroll: UniformListScrollHandle,
    staged_scroll: UniformListScrollHandle,
    selection_shown: SelectionShown,
    /// In place of the lists while open (agent C).
    stash_pane: Entity<StashPane>,
    submodules_pane: Entity<SubmodulesPane>,
    _subscriptions: Vec<Subscription>,
}

impl ChangesTab {
    pub fn new(
        shell: Entity<ShellViewModel>,
        controller: Entity<WorkspaceController>,
        changes: Entity<ChangesWorkflow>,
        selection_shown: SelectionShown,
        cx: &mut Context<Self>,
    ) -> Self {
        let (stashes, list_state) = (controller.read(cx).stashes().clone(), changes.read(cx).list_state().clone());
        let composer = shell.read(cx).composer().clone();
        let subscriptions = vec![
            redraw_on(&shell, cx),
            redraw_on(&composer, cx),
            redraw_on(&controller, cx),
            redraw_on(&changes, cx),
            redraw_on(&list_state, cx),
            redraw_on(&stashes, cx),
        ];
        let stash_pane = cx.new(|cx| StashPane::new(stashes.clone(), cx));
        let submodule_list = controller.read(cx).submodule_list().clone();
        let submodules_pane = cx.new(|cx| SubmodulesPane::new(submodule_list, cx));
        ChangesTab {
            stash_pane,
            submodules_pane,
            shell,
            controller,
            changes,
            unstaged_scroll: UniformListScrollHandle::new(),
            staged_scroll: UniformListScrollHandle::new(),
            selection_shown,
            _subscriptions: subscriptions,
        }
    }

    /// The layout the window gives the cached area.
    pub fn area_style() -> gpui::StyleRefinement {
        gpui::StyleRefinement::default().flex_1().min_h(px(0.)).w_full()
    }

    /// A click on a row: selects it alone.
    pub fn select_file(&mut self, section: ChangeSection, index: usize, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let Some(item) = changes.list_of(section).get(index).cloned() else { return };
        if changes.selected().is_some_and(|selected| Arc::ptr_eq(selected, &item)) && changes.selection().count() == 1 {
            return;
        }
        self.selection_shown.mark();
        self.changes.update(cx, |changes, cx| changes.set_selection(ChangeSelection::single(Some(&item)), cx));
    }

    /// Up and down: the next or previous row across both lists.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let changes = self.changes.read(cx);
        let (unstaged, staged) = (changes.unstaged().clone(), changes.staged().clone());
        let total = unstaged.len() + staged.len();
        if total == 0 {
            return;
        }
        let current = changes.selected().and_then(|selected| match changes.selection().section() {
            ChangeSection::Unstaged => unstaged.iter().position(|item| Arc::ptr_eq(item, selected)),
            ChangeSection::Staged => {
                staged.iter().position(|item| Arc::ptr_eq(item, selected)).map(|i| unstaged.len() + i)
            }
        });
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, total as isize - 1) as usize,
            None => 0,
        };
        let (section, index) = if next < unstaged.len() {
            (ChangeSection::Unstaged, next)
        } else {
            (ChangeSection::Staged, next - unstaged.len())
        };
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
}

impl Render for ChangesTab {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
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
        let identity = self.shell.read(cx).identity(cx);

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
        let unstaged_section = has_unstaged.then(|| self.render_section(ChangeSection::Unstaged, &palette, cx));
        let staged_section = has_staged.then(|| self.render_section(ChangeSection::Staged, &palette, cx));

        probe_scope(
            cx.entity_id(),
            div()
                .size_full()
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
                // C#: the `ChangesPane` grid's rows: conflict tools, cherry-pick note, Submodules row, stash row,
                // composer.
                .children(conflicts::conflict_tools(cx))
                .children(conflicts::cherry_pick_note(cx))
                .children(submodules_row(cx))
                .when(stash_total > 0, |d| {
                    d.child(crate::views::stash::stash_row::stash_row(stash_total, stash_here, &palette))
                })
                .child(composer::composer(&branch, identity.as_ref(), &palette)),
        )
    }
}
