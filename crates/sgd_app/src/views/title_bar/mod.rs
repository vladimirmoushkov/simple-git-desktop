//! The title, 44 px: the repository chip over the sidebar, the worktree and branch chips, the sync button, settings
//! and the window's caption buttons. Port of `Views/TitleBar.axaml(.cs)`; the app icon across the title and status rows
//! is `app_icon` (C#: `MainWindow`'s `AppIconButton`), drawn by the window over both rows.
//!
//! An entity: it owns the open flyout (a `SelectorPanel` over one of the title bar's selector view models) and the
//! sync menu, and reads the shell's `TitleBarViewModel` (the chips' texts, the selectors, the sync button's state and
//! its commits card) and `WorkspaceController`. It is embedded uncached (`.child(entity)`): GPUI does not replay a
//! cached view's window control areas (`window_control_area`: the drag region and the caption buttons), so a cached
//! title bar would stop moving and maximizing the window after its first reuse.
//!
//! | C# | Rust |
//! | --- | --- |
//! | `TitleBar.axaml` (layout, drag region) | `mod.rs`, `layout.rs` (the widths) |
//! | `Button.chip` (repository, worktree, branch) | `chip.rs` |
//! | `Controls/SelectorPanel.axaml`, `SelectorFlyout` | `selector.rs` |
//! | the sync split button | `sync_button.rs` |
//! | the sync `MenuFlyout` | `controls::CommandMenu` (opened here) |
//! | `SyncCard.axaml` and the card's flyout | `sync_card.rs` |
//! | `MainWindow`'s caption buttons | `caption.rs` |
//! | `WindowChrome*.cs` | `chrome.rs` |
//! | `MainWindow`'s `AppIconButton` | `app_icon.rs` |
//! | the command icon keys (`Application.FindResource`) | `icons.rs` |
//!
//! Probes (`views::probe`): `chip:repository|worktree|branch`, `sync:group`, `sync:primary`, `sync:menu-button`,
//! `sync:menu`, `sync:menu:<i>`, `sync:card`, `settings`, `caption:minimize|maximize|close`, `app-icon`, and in an
//! open flyout `selector:<kind>:filter`, `selector:<kind>:row:<i>`, `selector:<kind>:action:<row>:<n>`,
//! `selector:<kind>:footer:<i>`.

mod app_icon;
mod caption;
mod chip;
pub mod chrome;
mod icons;
pub mod layout;
pub mod selector;
mod sync_button;
mod sync_card;

#[cfg(any(test, feature = "selfcheck"))]
mod tests;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, Context, DismissEvent, Entity, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Render, Styled, Subscription, Window, WindowControlArea, div, prelude::*, px,
};
use sgd_workspace::commands::{repository_commands, settings_commands};
use sgd_workspace::header::CloseGuard;
use sgd_workspace::selectors::{BranchItem, RepositoryItem, SelectorViewModel, WorktreeItem};
use sgd_workspace::shell::{SyncCardEvent, SyncViewModel, TitleBarViewModel};
use sgd_workspace::workflow::WorkspaceController;

pub use self::app_icon::app_icon;
use self::caption::{CaptionAction, caption_button};
use self::chip::Chip;
use self::chrome::Chrome;
use self::layout::{
    BRANCH_CHIP_MAX, CHIP_SPACING, MIN_CHIP_WIDTH, WORKTREE_CHIP_MAX, chip_natural_width, distribute, text_width,
};
use self::selector::SelectorPanel;
use self::sync_button::sync_layout;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::{CommandMenu, MenuEntry, MenuEvent};
use crate::kit::{ic, probe};
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};
use crate::views::probe::UiBounds;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlyoutKind {
    Repository,
    Worktree,
    Branch,
}

impl FlyoutKind {
    /// The name the probes use.
    pub fn name(self) -> &'static str {
        match self {
            FlyoutKind::Repository => "repository",
            FlyoutKind::Worktree => "worktree",
            FlyoutKind::Branch => "branch",
        }
    }
}

enum FlyoutView {
    Repository(Entity<SelectorPanel<RepositoryItem>>),
    Worktree(Entity<SelectorPanel<WorktreeItem>>),
    Branch(Entity<SelectorPanel<BranchItem>>),
}

impl FlyoutView {
    /// The keyboard is in the flyout (its filter field).
    fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        use gpui::Focusable as _;
        match self {
            FlyoutView::Repository(view) => view.focus_handle(cx).contains_focused(window, cx),
            FlyoutView::Worktree(view) => view.focus_handle(cx).contains_focused(window, cx),
            FlyoutView::Branch(view) => view.focus_handle(cx).contains_focused(window, cx),
        }
    }

    fn any_view(&self) -> AnyView {
        match self {
            FlyoutView::Repository(view) => view.clone().into(),
            FlyoutView::Worktree(view) => view.clone().into(),
            FlyoutView::Branch(view) => view.clone().into(),
        }
    }
}

pub struct Flyout {
    pub kind: FlyoutKind,
    view: FlyoutView,
    _dismiss: Subscription,
}

/// A flyout dismissed by an outside press this recently is not opened again by the click that dismissed it (the press
/// is on the chip that opened it).
const REOPEN_GUARD: Duration = Duration::from_millis(200);
/// Focus the closing menu hands back to the sync button is not a visit: the commits card does not open for it.
const HANDED_BACK: Duration = Duration::from_millis(500);

/// How far the pointer must travel with the title's press held before the window starts moving: enough that a
/// click's jitter stays a click, and the double click's second press arrives.
const DRAG_START: f32 = 4.;

pub struct TitleBar {
    controller: Entity<WorkspaceController>,
    title: Entity<TitleBarViewModel>,
    /// Where the keyboard goes when a flyout closes (the window's own focus).
    return_focus: FocusHandle,
    chrome: Chrome,
    /// The sidebar's width as the last render read it from the splitter (the repository chip's column follows it).
    sidebar_width: f32,
    flyout: Option<Flyout>,
    /// The sync menu (`controls::CommandMenu`): Fetch, Pull, Push, a separator and Rewrite remote branch….
    sync_menu: Entity<CommandMenu>,
    last_dismiss: Option<(FlyoutKind, Instant)>,
    last_menu_dismiss: Option<Instant>,
    focus_handed_back: Option<Instant>,
    chip_focus: [FocusHandle; 3],
    settings_focus: FocusHandle,
    settings_hovered: bool,
    /// Where the title's empty part was last pressed with the left button, until the pointer moves far enough to
    /// start the window's move (a press alone must not take the pointer, or a double click never arrives), or the
    /// button is released.
    title_press: Option<gpui::Point<gpui::Pixels>>,
    primary_focus: FocusHandle,
    menu_focus: FocusHandle,
    /// The widths of the three chips as the last render laid them out (the flyouts are as wide as their chip).
    chip_widths: [f32; 3],
    _subscriptions: Vec<Subscription>,
}

impl TitleBar {
    /// A left press on the title row — on the row itself, or on a chip over it. A chip occludes the row, so its
    /// own hitbox hides the row's handlers from the hit test; the chip reports its press here. A single press only
    /// remembers where it started (the window's move begins on the first real motion, so a double click's second
    /// press still arrives); a second press maximizes or restores the window.
    fn title_pressed(&mut self, event: &gpui::MouseDownEvent, window: &mut Window) {
        self.title_press = (event.click_count == 1).then_some(event.position);
        self.chrome.press_title(event.click_count, window);
    }

    /// A pointer move while the title's press is held: once it has travelled past [`DRAG_START`], the window
    /// starts moving under the window manager, which then swallows the release — a drag never opens the chip's
    /// flyout under the pointer.
    fn title_moved(&mut self, event: &gpui::MouseMoveEvent, window: &mut Window) {
        if event.pressed_button == Some(MouseButton::Left)
            && let Some(origin) = self.title_press
            && (event.position.x - origin.x).abs() + (event.position.y - origin.y).abs() > px(DRAG_START)
        {
            self.title_press = None;
            self.chrome.drag_title(window);
        }
    }
}

/// The close guard's rule (C#: `MainWindow.Closing` and `CloseGuard`): true when the window may close now. While a
/// write that must finish runs, the window stays and closes itself afterwards.
fn request_close(title: &Entity<TitleBarViewModel>, window: &mut Window, cx: &mut App) -> bool {
    let Some(actions) = title.read(cx).actions().cloned() else { return true };
    let guard = actions.read(cx).close_guard().clone();
    let handle = window.window_handle();
    CloseGuard::request_close(
        &guard,
        Box::new(move |cx| {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }),
        cx,
    )
}

impl TitleBar {
    pub fn new(
        controller: Entity<WorkspaceController>,
        title: Entity<TitleBarViewModel>,
        return_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let card = title.read(cx).sync_card().clone();
        let primary_focus = cx.focus_handle().tab_stop(true);
        let mut subscriptions = vec![
            cx.observe(&title, |_, _, cx| cx.notify()),
            cx.observe(&controller, |_, _, cx| cx.notify()),
            cx.observe(&card, |_, _, cx| cx.notify()),
            cx.subscribe(&card, |_, _, _: &SyncCardEvent, cx| cx.notify()),
            // Keyboard focus on the primary segment (not a click, not focus the menu handed back) opens the card.
            cx.on_focus(&primary_focus, window, {
                let card = card.clone();
                move |this, window, cx| {
                    let handed_back = this.focus_handed_back.is_some_and(|at| at.elapsed() < HANDED_BACK);
                    if window.last_input_was_keyboard() && !handed_back {
                        card.update(cx, |card, cx| card.keyboard_focus_entered(cx));
                    }
                }
            }),
            cx.on_blur(&primary_focus, window, {
                let card = card.clone();
                move |_, _, cx| card.update(cx, |card, cx| card.keyboard_focus_left(cx))
            }),
            // The window losing activation dismisses the card.
            cx.observe_window_activation(window, {
                let card = card.clone();
                move |_, window, cx| {
                    if !window.is_window_active() {
                        card.update(cx, |card, cx| card.dismiss(cx));
                    }
                }
            }),
        ];
        let sync_menu = cx.new(|cx| {
            let mut menu = CommandMenu::new("Sync options", cx);
            // C#'s sync menu is about 300 px wide.
            menu.set_min_width(300.);
            menu
        });
        subscriptions.push(cx.subscribe(&sync_menu, |this, _, _: &MenuEvent, cx| this.sync_menu_closed(cx)));
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(cx.observe(&registry, |_, _, cx| cx.notify()));
        }
        // Closing the window waits for a write that must finish (inconsistency 20).
        {
            let title = title.clone();
            window.on_window_should_close(cx, move |window, cx| request_close(&title, window, cx));
        }
        TitleBar {
            controller,
            title,
            return_focus,
            chrome: Chrome::current(),
            sidebar_width: 382.,
            flyout: None,
            sync_menu,
            last_dismiss: None,
            last_menu_dismiss: None,
            focus_handed_back: None,
            chip_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            settings_focus: cx.focus_handle().tab_stop(true),
            settings_hovered: false,
            title_press: None,
            primary_focus,
            menu_focus: cx.focus_handle().tab_stop(true),
            chip_widths: [303., 240., 300.],
            _subscriptions: subscriptions,
        }
    }

    /// Escape: dismisses the commits card if it is open. True when it did (the key is used).
    pub fn dismiss_card(&mut self, cx: &mut Context<Self>) -> bool {
        let card = self.title.read(cx).sync_card().clone();
        let open = card.read(cx).is_open();
        if open {
            card.update(cx, |card, cx| card.dismiss(cx));
        }
        open
    }

    /// Where F6 enters the title: the repository chip (C#: `TitleBar.FocusTarget`); none while the chip is disabled
    /// (a write runs), as C#'s `MovePaneFocus` skips a target that is not enabled.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        self.title.read(cx).can_switch(cx).then(|| self.chip_focus[0].clone())
    }

    /// The open flyout, if any.
    pub fn flyout_kind(&self) -> Option<FlyoutKind> {
        self.flyout.as_ref().map(|flyout| flyout.kind)
    }

    pub fn is_sync_menu_open(&self, cx: &App) -> bool {
        self.sync_menu.read(cx).is_open()
    }

    // ------------------------------------------------------------------ the selector flyouts

    /// Whether the chip of `kind` can be used (C#: the chips' `IsEnabled` and the commands' conditions).
    fn can_open(&self, kind: FlyoutKind, cx: &App) -> bool {
        let title = self.title.read(cx);
        match kind {
            FlyoutKind::Repository => title.can_switch(cx),
            FlyoutKind::Worktree => title.can_switch(cx) && self.controller.read(cx).has_session(),
            FlyoutKind::Branch => title.can_switch_branch(cx) && title.show_branch(),
        }
    }

    /// A chip's click and its command (`repository.showSelector`, ...): opens its flyout, or closes it when open. The
    /// flyout is there in this frame: its rows are the cached ones, and the read behind them (if the repository changed)
    /// shows when it arrives.
    pub fn toggle_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.flyout.as_ref().is_some_and(|f| f.kind == kind) {
            self.close_flyout(window, cx);
            return;
        }
        // The press that dismissed this very flyout (an outside press on its chip) must not reopen it.
        if let Some((last, at)) = self.last_dismiss
            && last == kind
            && at.elapsed() < REOPEN_GUARD
        {
            return;
        }
        if !self.can_open(kind, cx) {
            return;
        }
        self.close_flyout(window, cx);
        self.sync_menu.update(cx, |menu, cx| menu.close(window, cx));
        self.open_flyout(kind, window, cx);
    }

    fn open_flyout(&mut self, kind: FlyoutKind, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.clone();
        let width = self.chip_widths[kind as usize].clamp(360., 480.);
        let (view, dismiss) = match kind {
            FlyoutKind::Repository => {
                let model = title.read(cx).repository_selector().clone();
                SelectorViewModel::opened(&model, cx);
                let panel = cx.new(|cx| SelectorPanel::new("repository", model, title, width, window, cx));
                let dismiss = cx.subscribe_in(&panel, window, |this, _, _: &DismissEvent, window, cx| {
                    this.close_flyout(window, cx)
                });
                (FlyoutView::Repository(panel), dismiss)
            }
            FlyoutKind::Worktree => {
                let model = title.read(cx).worktree_selector().clone();
                SelectorViewModel::opened(&model, cx);
                let panel = cx.new(|cx| SelectorPanel::new("worktree", model, title, width, window, cx));
                let dismiss = cx.subscribe_in(&panel, window, |this, _, _: &DismissEvent, window, cx| {
                    this.close_flyout(window, cx)
                });
                (FlyoutView::Worktree(panel), dismiss)
            }
            FlyoutKind::Branch => {
                let model = title.read(cx).branch_selector().clone();
                SelectorViewModel::opened(&model, cx);
                let panel = cx.new(|cx| SelectorPanel::new("branch", model, title, width, window, cx));
                let dismiss = cx.subscribe_in(&panel, window, |this, _, _: &DismissEvent, window, cx| {
                    this.close_flyout(window, cx)
                });
                (FlyoutView::Branch(panel), dismiss)
            }
        };
        self.flyout = Some(Flyout { kind, view, _dismiss: dismiss });
        cx.notify();
    }

    pub fn close_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(flyout) = self.flyout.take() else { return };
        self.last_dismiss = Some((flyout.kind, Instant::now()));
        let title = self.title.read(cx);
        match flyout.kind {
            FlyoutKind::Repository => {
                title.repository_selector().clone().update(cx, |selector, cx| selector.closed(cx))
            }
            FlyoutKind::Worktree => title.worktree_selector().clone().update(cx, |selector, cx| selector.closed(cx)),
            FlyoutKind::Branch => title.branch_selector().clone().update(cx, |selector, cx| selector.closed(cx)),
        }
        // Focus goes back to the window unless something took it meanwhile (the dialog an action opened).
        if flyout.view.holds_focus(window, cx) {
            window.focus(&self.return_focus, cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ the sync menu and card

    /// The sync menu's command (`sync.showMenu`), Down on a segment: opens the menu under the sync group, right edges
    /// aligned.
    pub fn open_sync_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sync_menu.read(cx).is_open() || !self.title.read(cx).sync().is_visible() {
            return;
        }
        let Some(group) = UiBounds::of(cx).get("sync:group") else { return };
        self.close_flyout(window, cx);
        let entries: Vec<MenuEntry> = SyncViewModel::menu_items()
            .into_iter()
            .map(|item| match item {
                None => MenuEntry::Separator,
                // The commands' icons (`IconFetch`, `IconPull`, `IconPush`); Rewrite has none.
                Some(id) => match id {
                    repository_commands::FETCH => MenuEntry::WithIcon(id, "IconFetch"),
                    repository_commands::PULL => MenuEntry::WithIcon(id, "IconPull"),
                    repository_commands::PUSH => MenuEntry::WithIcon(id, "IconPush"),
                    _ => MenuEntry::Command(id),
                },
            })
            .collect();
        self.sync_menu.update(cx, |menu, cx| menu.open_below(group, true, &entries, window, cx));
        if self.sync_menu.read(cx).is_open() {
            // The card closes and stays closed while the menu is open.
            let card = self.title.read(cx).sync_card().clone();
            card.update(cx, |card, cx| card.menu_opened(cx));
        }
        cx.notify();
    }

    /// The chevron segment's click: opens the menu, or closes it when open.
    pub fn toggle_sync_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sync_menu.read(cx).is_open() {
            self.sync_menu.update(cx, |menu, cx| menu.close(window, cx));
        } else if !self.last_menu_dismiss.is_some_and(|at| at.elapsed() < REOPEN_GUARD) {
            self.open_sync_menu(window, cx);
        }
    }

    /// The menu closed (a choice, Escape, a press outside): the commits card may open again, and the focus the menu
    /// hands back to the sync button is not a visit to it.
    fn sync_menu_closed(&mut self, cx: &mut Context<Self>) {
        self.last_menu_dismiss = Some(Instant::now());
        self.focus_handed_back = Some(Instant::now());
        let card = self.title.read(cx).sync_card().clone();
        card.update(cx, |card, cx| card.menu_closed(cx));
        cx.notify();
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let chrome = self.chrome;
        let has_session = self.controller.read(cx).has_session();
        let viewport: f32 = window.viewport_size().width.into();

        // The widths (C#: the grid columns, `ShrinkPanel`): the chips share what the sync button, Settings and the
        // window controls leave.
        let (repository, worktree, branch, show_branch, parent, sync_state) = {
            let title = self.title.read(cx);
            (
                (title.repository_text().clone(), title.repository_tooltip().clone()),
                (title.worktree_text().clone(), title.worktree_tooltip().clone()),
                (title.branch_text().clone(), title.branch_tooltip().clone()),
                title.show_branch(),
                title.has_repository_parent().then(|| title.repository_parent_text().clone()),
                title.sync().state(),
            )
        };
        let sync = (has_session && sync_state.is_visible()).then(|| sync_layout(sync_state, window));
        let caption_width = if chrome.shows_caption_buttons() { 3. * 46. } else { 0. };
        let sync_total = sync.as_ref().map_or(0., |sync| sync.width + 6.);
        let sidebar_width: f32 = crate::views::splitter::sidebar_width(cx).into();
        self.sidebar_width = sidebar_width;
        let column = sidebar_width + 1.;
        let chips_room = viewport - column - 8. - 32. - sync_total - 34. - caption_width;
        let group_right = viewport - caption_width - 34. - 6.;
        let mut naturals = Vec::new();
        if has_session {
            let text = text_width(window, &worktree.0, 13., FontWeight::SEMIBOLD);
            naturals.push(chip_natural_width(text).min(WORKTREE_CHIP_MAX));
        }
        if has_session && show_branch {
            let text = text_width(window, &branch.0, 13., FontWeight::SEMIBOLD);
            naturals.push(chip_natural_width(text).min(BRANCH_CHIP_MAX));
        }
        let widths = distribute(&naturals, CHIP_SPACING, chips_room, MIN_CHIP_WIDTH);
        let repository_width = (self.sidebar_width - chrome.leading_inset() - 7.).max(0.);
        self.chip_widths =
            [repository_width, widths.first().copied().unwrap_or(0.), widths.get(1).copied().unwrap_or(0.)];

        let can_switch = self.title.read(cx).can_switch(cx);
        let can_switch_branch = self.can_open(FlyoutKind::Branch, cx);
        let repository_chip = self.chip(
            Chip {
                kind: FlyoutKind::Repository,
                id: "repository-chip",
                name: "Repository",
                leading: ic::REPOSITORY,
                text: repository.0,
                parent,
                tooltip: repository.1,
                enabled: can_switch,
                width: repository_width,
                focus: self.chip_focus[0].clone(),
            },
            &palette,
            cx,
        );
        let worktree_chip = has_session.then(|| {
            self.chip(
                Chip {
                    kind: FlyoutKind::Worktree,
                    id: "worktree-chip",
                    name: "Worktree",
                    leading: ic::WORKTREE,
                    text: worktree.0.clone(),
                    parent: None,
                    tooltip: worktree.1.clone(),
                    enabled: can_switch,
                    width: self.chip_widths[1],
                    focus: self.chip_focus[1].clone(),
                },
                &palette,
                cx,
            )
        });
        let branch_chip = (has_session && show_branch).then(|| {
            self.chip(
                Chip {
                    kind: FlyoutKind::Branch,
                    id: "branch-chip",
                    name: "Branch",
                    leading: ic::BRANCH,
                    text: branch.0.clone(),
                    parent: None,
                    tooltip: branch.1.clone(),
                    enabled: can_switch_branch,
                    width: self.chip_widths[2],
                    focus: self.chip_focus[2].clone(),
                },
                &palette,
                cx,
            )
        });
        let sync_group = sync.map(|sync| self.render_sync(&sync, group_right, &palette, window, cx));

        let settings = command::command(settings_commands::OPEN_SETTINGS, cx);
        let mut settings_a11y = A11y::button("Settings").help(settings.description.clone()).disabled(!settings.enabled);
        if let Some(gesture) = settings.gesture.clone() {
            settings_a11y = settings_a11y.shortcut(gesture);
        }
        // The hit area never moves. Only the glyph turns, so an edge click cannot
        // fall through to a title-bar drag while the pointer is over the gear.
        let focused = self.settings_focus.is_focused(window) && window.last_input_was_keyboard();
        let ink = if !settings.enabled {
            palette.chrome_line
        } else if self.settings_hovered || focused {
            palette.chrome_text
        } else {
            palette.chrome_muted
        };
        let gear = crate::kit::icon(ic::SETTINGS, 18., ink);
        let gear = if settings.enabled && self.settings_hovered && !cx.reduce_motion() {
            use gpui::AnimationExt as _;
            gear.with_animation("settings-turn", gpui::Animation::new(Duration::from_millis(130)), |svg, t| {
                let eased = 1. - (1. - t).powi(3);
                svg.with_transformation(gpui::Transformation::rotate(gpui::percentage(eased / 12.)))
            })
            .into_any_element()
        } else {
            gear.into_any_element()
        };
        let settings_button = div()
            .id("settings")
            .a11y(settings_a11y)
            .key_context("SgButton")
            .track_focus(&self.settings_focus)
            .occlude()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(30.))
            .mr(px(4.))
            .rounded(px(8.))
            .when(focused || self.settings_hovered, |d| {
                // Inset the outline without changing either layout or hit bounds.
                d.child(
                    div().absolute().top_0().left_0().size_full().rounded(px(8.)).border_1().border_color(if focused {
                        palette.chrome_accent
                    } else {
                        palette.selector_line
                    }),
                )
            })
            .when(settings.enabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(palette.chrome_hover))
                    .active(move |s| s.bg(palette.selector_open))
                    .on_hover(cx.listener(|this, hover: &bool, _, cx| {
                        if this.settings_hovered != *hover {
                            this.settings_hovered = *hover;
                            cx.notify();
                        }
                    }))
                    .on_action(|_: &crate::controls::button::Press, window, cx| {
                        command::execute(settings_commands::OPEN_SETTINGS, window, cx);
                    })
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .bind_command(settings_commands::OPEN_SETTINGS, cx)
            .child(probe("settings"))
            .child(gear);

        let captions = chrome.shows_caption_buttons().then(|| {
            let by_hand = chrome.moves_by_hand();
            let title_vm = self.title.clone();
            let maximized = window.is_maximized();
            let minimize: Option<CaptionAction> =
                by_hand.then(|| Rc::new(|window: &mut Window, _: &mut App| window.minimize_window()) as CaptionAction);
            let maximize: Option<CaptionAction> =
                by_hand.then(|| Rc::new(|window: &mut Window, _: &mut App| window.zoom_window()) as CaptionAction);
            let close: Option<CaptionAction> = by_hand.then(|| {
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    if request_close(&title_vm, window, cx) {
                        window.remove_window();
                    }
                }) as CaptionAction
            });
            div()
                .flex()
                .flex_row()
                .h_full()
                .flex_none()
                .child(caption_button(
                    "minimize",
                    "Minimize",
                    ic::CAPTION_MIN,
                    WindowControlArea::Min,
                    false,
                    &palette,
                    minimize,
                ))
                .child(caption_button(
                    "maximize",
                    if maximized { "Restore" } else { "Maximize" },
                    if maximized { ic::CAPTION_RESTORE } else { ic::CAPTION_MAX },
                    WindowControlArea::Max,
                    false,
                    &palette,
                    maximize,
                ))
                .child(caption_button(
                    "close",
                    "Close",
                    ic::CAPTION_CLOSE,
                    WindowControlArea::Close,
                    true,
                    &palette,
                    close,
                ))
        });

        div()
            .id("title")
            .window_control_area(WindowControlArea::Drag)
            // The capture phase, so the press is seen under the chips and the app icon too, which stop the
            // propagation of their own: the whole row drags and double-clicks, while a click that never moves
            // still reaches the control under it (a move the window manager takes swallows the release, so the
            // chip's flyout stays shut). A single press only remembers where it started: the move begins on the
            // first real motion below, so a second press here still arrives as the double click's.
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, window, _| {
                if event.button == MouseButton::Left {
                    this.title_pressed(event, window);
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| this.title_moved(event, window)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, _| this.title_press = None),
            )
            .flex_none()
            .w_full()
            .h(px(44.))
            .flex()
            .flex_row()
            .items_center()
            // Column 0: the repository chip spans the sidebar, after the app icon (72 px; 78 after the traffic lights).
            .child(
                div()
                    .w(px(self.sidebar_width))
                    .flex_none()
                    .pl(px(chrome.leading_inset()))
                    .pr(px(7.))
                    .flex()
                    .child(repository_chip),
            )
            // Column 1: the seam.
            .child(div().w(px(1.)).flex_none())
            // Column 2: the worktree and branch chips, a drag region (at least 32 px), the sync group, Settings and the
            // window controls.
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .ml(px(8.))
                    .mr(px(32.))
                    .flex()
                    .flex_row()
                    .gap(px(CHIP_SPACING))
                    .children(worktree_chip)
                    .children(branch_chip),
            )
            .children(sync_group)
            .child(settings_button)
            .children(captions)
    }
}
