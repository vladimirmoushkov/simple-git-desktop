//! The title, 44 px: the repository chip over the sidebar, the worktree and branch chips, the sync button, settings
//! and the window's caption buttons. Port of `Views/TitleBar.axaml(.cs)`; the app icon across the title and status
//! rows is `app_icon` (C#: `MainWindow`'s `AppIconButton`), drawn by the window over both rows.
//!
//! Owner: agent A (with the window chrome: `caption.rs`, `app_icon.rs`).
//!
//! An entity: it owns the open flyout (a `Selector`) and the sync menu, and reads the shell's `TitleBarViewModel`
//! and `WorkspaceController`. It is embedded uncached (`.child(entity)`): GPUI does not replay a cached view's window
//! control areas (`window_control_area`: the drag region and the caption buttons), so a cached title bar would stop
//! moving and maximizing the window after its first reuse.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `TitleBar.axaml` (layout, drag region) | `mod.rs` |
//! | `Button.chip` (repository, worktree, branch) | `chip.rs` |
//! | `Controls/SelectorPanel.axaml` (the flyout) | `selector.rs` |
//! | the sync split button and its menu | `sync_button.rs` |
//! | `SyncCard.axaml` | `sync_card.rs` |
//! | `MainWindow`'s caption buttons (`WindowChromeAdapter`) | `caption.rs` |
//! | `MainWindow`'s `AppIconButton` | `app_icon.rs` |

mod app_icon;
mod caption;
mod chip;
pub mod selector;
mod sync_button;
mod sync_card;

use std::time::Instant;

use gpui::{
    App, Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    WindowControlArea, div, prelude::*, px,
};
use sgd_workspace::shell::TitleBarViewModel;
use sgd_workspace::workflow::WorkspaceController;

pub use self::app_icon::app_icon;
use self::caption::caption_button;
use self::selector::{SelItem, Selector, SelectorEvent};
use self::sync_button::sync_view;
use crate::kit::{ic, icon_button, tip};
use crate::palette::Palette;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlyoutKind {
    Repository,
    Worktree,
    Branch,
    Sync,
}

pub struct Flyout {
    pub kind: FlyoutKind,
    pub view: Entity<Selector>,
    _subscriptions: Vec<Subscription>,
}

pub struct TitleBar {
    controller: Entity<WorkspaceController>,
    title: Entity<TitleBarViewModel>,
    /// Where the keyboard goes when a flyout closes (the window's own focus).
    return_focus: FocusHandle,
    flyout: Option<Flyout>,
    sync_menu: bool,
    last_dismiss: Option<(FlyoutKind, Instant)>,
}

impl TitleBar {
    pub fn new(
        controller: Entity<WorkspaceController>,
        title: Entity<TitleBarViewModel>,
        return_focus: FocusHandle,
    ) -> Self {
        TitleBar { controller, title, return_focus, flyout: None, sync_menu: false, last_dismiss: None }
    }

    /// The open flyout, if any.
    pub fn flyout_kind(&self) -> Option<FlyoutKind> {
        self.flyout.as_ref().map(|flyout| flyout.kind)
    }

    pub fn is_sync_menu_open(&self) -> bool {
        self.sync_menu
    }

    /// The sync menu's command (`sync.showMenu`) and the chevron segment.
    pub fn toggle_sync_menu(&mut self, cx: &mut Context<Self>) {
        self.sync_menu = !self.sync_menu;
        cx.notify();
    }

    pub(crate) fn close_sync_menu(&mut self, cx: &mut Context<Self>) {
        self.sync_menu = false;
        cx.notify();
    }

    /// A chip's click and its command (`repository.showSelector`, ...): opens its flyout, or closes it when open.
    pub fn toggle_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.flyout.as_ref().is_some_and(|f| f.kind == kind) {
            self.close_flyout(window, cx);
            return;
        }
        // The click that dismissed this very flyout (an outside press) must not reopen it.
        if let Some((last, at)) = self.last_dismiss
            && last == kind
            && at.elapsed().as_millis() < 200
        {
            return;
        }
        self.open_flyout(kind, window, cx);
    }

    fn open_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        let (placeholder, items, footer, empty, width) = self.flyout_content(kind, cx);
        let view = cx.new(|cx| Selector::new(placeholder, items, footer, empty, width, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&view, window, |this, _view, event: &SelectorEvent, window, cx| match event {
                SelectorEvent::Chosen(index) => this.flyout_chosen(*index, window, cx),
            }),
            cx.subscribe_in(&view, window, |this, _view, _: &gpui::DismissEvent, window, cx| {
                this.close_flyout(window, cx);
            }),
        ];
        self.flyout = Some(Flyout { kind, view, _subscriptions: subscriptions });
        cx.notify();
    }

    pub fn close_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(flyout) = self.flyout.take() {
            self.last_dismiss = Some((flyout.kind, Instant::now()));
            window.focus(&self.return_focus, cx);
            cx.notify();
        }
    }

    fn flyout_chosen(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.flyout.as_ref().map(|f| f.kind);
        if kind == Some(FlyoutKind::Worktree) {
            let current = self.controller.read(cx).session().and_then(|session| session.location.worktree_path.clone());
            let chosen = self.title.read(cx).worktrees().get(index).map(|worktree| worktree.path.clone());
            if let Some(path) = chosen
                && Some(&path) != current.as_ref()
            {
                self.close_flyout(window, cx);
                self.controller.update(cx, |controller, cx| controller.open(&path, cx));
                return;
            }
        }
        // Repository, branch and the sync menu wait for the header actions (`HeaderActions`).
        self.close_flyout(window, cx);
    }

    #[allow(clippy::type_complexity)]
    fn flyout_content(
        &self,
        kind: FlyoutKind,
        cx: &App,
    ) -> (&'static str, Vec<SelItem>, Vec<(&'static str, &'static str)>, &'static str, f32) {
        let session = self.controller.read(cx).session().cloned();
        let current_worktree = session.as_ref().and_then(|session| session.location.worktree_path.clone());
        let title = self.title.read(cx);
        match kind {
            FlyoutKind::Worktree => {
                let items = title
                    .worktrees()
                    .iter()
                    .map(|worktree| {
                        let mut tags = Vec::new();
                        if worktree.is_main {
                            tags.push("Main");
                        }
                        if worktree.is_locked {
                            tags.push("Locked");
                        }
                        let mut actions = vec![(ic::LOCK, "Lock this worktree")];
                        if !worktree.is_main {
                            actions.push((ic::MOVE, "Move this worktree"));
                            actions.push((ic::TRASH, "Remove this worktree"));
                        }
                        SelItem {
                            title: worktree.name().into(),
                            detail: Some(
                                worktree
                                    .branch
                                    .clone()
                                    .unwrap_or_else(|| {
                                        if worktree.is_detached { "detached HEAD".into() } else { String::new() }
                                    })
                                    .into(),
                            )
                            .filter(|d: &gpui::SharedString| !d.is_empty()),
                            subtitle: Some(worktree.path.display().to_string().into()),
                            tags,
                            current: current_worktree.as_ref() == Some(&worktree.path),
                            actions,
                        }
                    })
                    .collect();
                ("Find a worktree", items, vec![(ic::PLUS, "New worktree…")], "No worktree matches", 456.)
            }
            FlyoutKind::Branch => {
                let branch = session.as_ref().and_then(|session| session.status.branch.clone());
                let items = title
                    .branches()
                    .iter()
                    .map(|reference| SelItem {
                        title: reference.name.clone().into(),
                        detail: reference
                            .worktree_path
                            .as_ref()
                            .filter(|p| Some(*p) != current_worktree.as_ref())
                            .and_then(|p| {
                                p.file_name().map(|n| gpui::SharedString::from(format!("in {}", n.to_string_lossy())))
                            }),
                        subtitle: None,
                        tags: Vec::new(),
                        current: branch.as_deref() == Some(reference.name.as_str()),
                        actions: Vec::new(),
                    })
                    .collect();
                ("Find a branch", items, vec![(ic::PLUS, "New branch…")], "No branch matches", 380.)
            }
            FlyoutKind::Repository => {
                let items = session
                    .iter()
                    .map(|session| SelItem {
                        title: session.repository_name.clone().into(),
                        detail: None,
                        subtitle: Some(session.main_path.clone().into()),
                        tags: Vec::new(),
                        current: true,
                        actions: Vec::new(),
                    })
                    .collect();
                ("Find a repository", items, vec![(ic::FOLDER_OPEN, "Open repository…")], "No repository matches", 456.)
            }
            FlyoutKind::Sync => ("", Vec::new(), Vec::new(), "", 0.),
        }
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let session = self.controller.read(cx).session().cloned();
        let has_session = session.is_some();
        let title = self.title.read(cx);
        let repository = (title.repository_text().clone(), title.repository_tooltip().clone());
        let worktree = (title.worktree_text().clone(), title.worktree_tooltip().clone());
        let branch = (title.branch_text().clone(), title.branch_tooltip().clone());
        let sync = session.as_ref().map(|session| sync_view(&session.status));
        let maximized = window.is_maximized();

        let repository_chip =
            self.chip(FlyoutKind::Repository, "repository-chip", ic::REPOSITORY, repository, has_session, &palette, cx);
        let worktree_chip =
            self.chip(FlyoutKind::Worktree, "worktree-chip", ic::WORKTREE, worktree, true, &palette, cx);
        let branch_chip = self.chip(FlyoutKind::Branch, "branch-chip", ic::BRANCH, branch, true, &palette, cx);

        div()
            .id("title")
            .window_control_area(WindowControlArea::Drag)
            .flex_none()
            .w_full()
            .h(px(44.))
            .flex()
            .flex_row()
            .items_center()
            // Column 0: the repository chip spans the sidebar, after the app icon (72 px) and before the seam.
            .child(div().w(px(383.)).flex_none().pl(px(72.)).pr(px(7.)).flex().child(repository_chip))
            .when(has_session, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .ml(px(8.))
                        .mr(px(32.))
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(worktree_chip.max_w(px(240.)))
                        .child(branch_chip.max_w(px(300.))),
                )
                .children(sync.map(|sync| self.render_sync(&sync, &palette, cx)))
            })
            .when(!has_session, |row| row.child(div().flex_1()))
            .child(
                icon_button(
                    "settings",
                    ic::SETTINGS,
                    16.,
                    30.,
                    palette.chrome_muted,
                    palette.chrome_hover,
                    palette.chrome_text,
                    6.,
                )
                .occlude()
                .mr(px(4.))
                .tooltip(tip("Settings")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .h_full()
                    .flex_none()
                    .child(caption_button("minimize", ic::CAPTION_MIN, WindowControlArea::Min, false, &palette))
                    .child(caption_button(
                        "maximize",
                        if maximized { ic::CAPTION_RESTORE } else { ic::CAPTION_MAX },
                        WindowControlArea::Max,
                        false,
                        &palette,
                    ))
                    .child(caption_button("close", ic::CAPTION_CLOSE, WindowControlArea::Close, true, &palette)),
            )
    }
}
