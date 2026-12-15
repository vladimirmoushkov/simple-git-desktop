//! What the window shows while no checkout is open. Port of `Views/WelcomeView.axaml(.cs)`: it replaces the sidebar and
//! the comparison under the status row while `ShellViewModel::show_welcome` holds (nothing open, nothing opening).
//!
//! The app's icon, "Open a repository", one line on what happens next and the three ways in: Add existing (primary),
//! Clone and Initialize, bound to `repository.addExisting`, `.clone` and `.initialize` (access keys A, L and I, as the
//! repository flyout's footer has them). There is no Git-missing panel: the app has its own Git engine and looks for no
//! Git program, so nothing here depends on one being installed.
//!
//! An entity: it owns the buttons' focus handles. `focus_target` (Add existing) is where start-up focus and F6 go
//! (C#: `FocusTarget`). Not cached: it draws only while it is shown, and it is small.

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*,
    px,
};
use sgd_workspace::commands::repository_commands;
use sgd_workspace::shell::ShellViewModel;

use crate::controls::ButtonKind;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::dialogs::command_button;
use crate::kit::icon;

/// The welcome icon: the worktree icon drawn with a 1.5 stroke (Lucide's own is 2).
const WELCOME_ICON: &str = "icons/folder-tree-thin.svg";
use crate::palette::Palette;

pub struct WelcomeView {
    add_existing: FocusHandle,
    clone: FocusHandle,
    initialize: FocusHandle,
    _subscriptions: Vec<gpui::Subscription>,
}

impl WelcomeView {
    pub fn new(shell: Entity<ShellViewModel>, cx: &mut Context<Self>) -> Self {
        let workspace = shell.read(cx).workspace().clone();
        let handle = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
        let mut subscriptions =
            vec![cx.observe(&workspace, |_, _, cx| cx.notify()), cx.observe(&shell, |_, _, cx| cx.notify())];
        if let Some(registry) = crate::views::command::registry(cx) {
            subscriptions.push(cx.observe(&registry, |_, _, cx| cx.notify()));
        }
        WelcomeView {
            add_existing: handle(cx),
            clone: handle(cx),
            initialize: handle(cx),
            _subscriptions: subscriptions,
        }
    }

    /// The first action (C#: `FocusTarget`): where focus starts and where F6 goes.
    pub fn focus_target(&self) -> FocusHandle {
        self.add_existing.clone()
    }

    /// The handles of the three actions, in tab order.
    pub fn tab_stops(&self, _cx: &App) -> Vec<FocusHandle> {
        vec![self.add_existing.clone(), self.clone.clone(), self.initialize.clone()]
    }
}

impl Focusable for WelcomeView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_target()
    }
}

impl Render for WelcomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let actions = div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .mt(px(14.))
            .child(probed(
                "welcome:add-existing",
                command_button("add-existing", repository_commands::ADD_EXISTING, "Add existing…", cx)
                    .kind(ButtonKind::Primary)
                    .focus(&self.add_existing),
            ))
            .child(probed(
                "welcome:clone",
                command_button("clone", repository_commands::CLONE, "Clone…", cx).focus(&self.clone),
            ))
            .child(probed(
                "welcome:initialize",
                command_button("initialize", repository_commands::INITIALIZE, "Initialize…", cx)
                    .focus(&self.initialize),
            ));
        div()
            .id("welcome")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            // The welcome screen reaches the window's bottom corners, which the root rounds on Linux.
            .rounded_b(crate::views::title_bar::chrome::Chrome::current().corner_radius(window))
            .bg(palette.panel_bg)
            .child(
                div()
                    .w(px(420.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    // C#: `Icon Size="32" Stroke="1.5"` with an 8 px margin under it, on top of the stack's 6 px spacing.
                    .child(div().mb(px(8.)).child(icon(WELCOME_ICON, 32., palette.accent)))
                    .child(
                        div()
                            .id("welcome-title")
                            .a11y(A11y::heading("Open a repository", 1))
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Open a repository"),
                    )
                    .child(div().text_color(palette.text_muted).child(crate::controls::a11y::text(
                        "welcome-hint",
                        "Add a checkout you already have, clone one, or start a new repository. Its worktrees and \
                         branches appear in the title bar.",
                    )))
                    .child(actions),
            )
    }
}

/// The button with its bounds recorded for the view tests (`views::probe`).
fn probed(id: &'static str, button: crate::controls::Button) -> gpui::Div {
    div().relative().flex_none().child(crate::kit::probe(id)).child(button)
}
