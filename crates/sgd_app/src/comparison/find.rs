//! Find in comparison (new in Rust). The bar lives only while open. Its matches are display
//! positions, so a change of document, layout or query invalidates the whole set.

use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, Subscription, Task, Window,
    div, prelude::*, px,
};
use std::sync::Arc;

use sgd_core::Cancel;
use sgd_model::{Document, Layout};
use sgd_workspace::comparison::find::{Matches, find};
use sgd_workspace::file_view::FileState;

use super::ComparisonPane;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::focus_stop;
use crate::kit::{ic, icon_button_named, probe};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};

pub(super) struct FindBar {
    input: Entity<TextInput>,
    _subscription: Subscription,
    hits: Matches,
    pending: Option<Task<()>>,
    cancel: Cancel,
    /// Previous, Next and Close, each a tab stop.
    stops: [FocusHandle; 3],
}

impl Drop for FindBar {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ComparisonPane {
    /// The text the find bar searches, and how it is laid out: the file's while one is shown.
    fn searched(&self, cx: &App) -> Option<(Arc<Document>, Layout)> {
        if self.file_mode.is_some() {
            return match self.file.read(cx).state() {
                FileState::Shown { document, .. } => Some((document.clone(), Layout::Unified)),
                _ => None,
            };
        }
        let shown = self.workflow.read(cx).document().filter(|shown| shown.has_rows())?;
        Some((shown.document.clone(), self.layout))
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_diff().read(cx).has_rows() {
            return;
        }
        // (a whole file has one side)
        let (name, help) = match self.file_mode.is_some() {
            true => ("Find in file", "Enter goes forward, Shift+Enter goes back, Esc closes."),
            false => {
                ("Find in comparison", "Search both sides. Enter goes forward, Shift+Enter goes back, Esc closes.")
            }
        };
        let bar = self.find.get_or_insert_with(|| {
            let input = cx.new(|cx| {
                let mut field = TextInput::new(name, cx).label(name).tab_stop(true);
                field.set_help(help, cx);
                field
            });
            let subscription =
                cx.subscribe_in(&input, window, |this, _, event: &TextInputEvent, window, cx| match event {
                    TextInputEvent::Changed => this.search_again(cx),
                    TextInputEvent::Confirm => this.move_match(false, window, cx),
                    TextInputEvent::Cancel => this.close_find(window, cx),
                });
            FindBar {
                input,
                _subscription: subscription,
                hits: Matches::default(),
                pending: None,
                cancel: Cancel::new(),
                stops: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            }
        });
        window.focus(&bar.input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_find(cx);
        self.focus(window, cx);
    }

    /// Takes the bar and its hit away, without moving the keyboard.
    pub(super) fn drop_find(&mut self, cx: &mut Context<Self>) {
        self.find_generation += 1;
        self.find = None;
        self.active_diff().clone().update(cx, |diff, cx| diff.show_match(None, cx));
        cx.notify();
    }

    pub(super) fn finding(&self) -> bool {
        self.find.as_ref().is_some_and(|bar| bar.pending.is_some())
    }

    pub(super) fn search_again(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else { return };
        self.find_generation += 1;
        bar.cancel.cancel();
        bar.pending = None;
        bar.hits = Matches::default();
        let query = bar.input.read(cx).text().to_string();
        self.active_diff().clone().update(cx, |diff, cx| diff.show_match(None, cx));
        cx.notify();
        let Some((document, layout)) = self.searched(cx) else { return };
        let Some(bar) = &mut self.find else { return };
        if query.is_empty() {
            return;
        }
        let generation = self.find_generation;
        bar.cancel = Cancel::new();
        let cancel = bar.cancel.clone();
        bar.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(80)).await;
            let hits = cx
                .background_spawn(sgd_workspace::threading::caught(
                    async move { find(&document, layout, &query, &cancel) },
                ))
                .await;
            // A search that panicked does not say "No matches".
            let hits = hits.unwrap_or_else(|error| {
                log::error!("the search failed: {}", error.detail());
                Matches::failed("The search failed: internal error")
            });
            this.update(cx, |this, cx| {
                if this.find_generation != generation {
                    return;
                }
                let Some(bar) = &mut this.find else { return };
                bar.pending = None;
                bar.hits = hits;
                let current = bar.hits.current();
                this.active_diff().clone().update(cx, |diff, cx| diff.show_match(current, cx));
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn move_match(&mut self, previous: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else {
            self.open_find(window, cx);
            return;
        };
        bar.hits.step(previous);
        let (current, field) = (bar.hits.current(), bar.input.read(cx).focus_handle(cx));
        self.active_diff().clone().update(cx, |diff, cx| diff.show_match(current, cx));
        window.focus(&field, cx);
        cx.notify();
    }

    pub(super) fn find_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let bar = self.find.as_ref()?;
        let palette = *Palette::get(cx);
        let status = if bar.input.read(cx).text().is_empty() {
            String::new()
        } else if bar.pending.is_some() {
            "Searching…".into()
        } else {
            bar.hits.status()
        };
        let enabled = bar.hits.current().is_some();
        let pane = cx.entity();
        let stops = bar.stops.clone();
        let step = |previous: bool, cx: &mut Context<Self>| {
            let (id, name, icon) = if previous {
                ("find:previous", "Previous match (Shift+Enter)", ic::CHEVRON_UP)
            } else {
                ("find:next", "Next match (Enter)", ic::CHEVRON_DOWN)
            };
            let fg = if enabled { palette.text } else { palette.text_disabled };
            let hover = if enabled { palette.row_hover } else { palette.panel_bg };
            let button = crate::kit::icon_button(id, icon, 16., 28., fg, hover, fg, 4.)
                .when(!enabled, |d| d.cursor_default())
                .a11y(A11y::button(name).disabled(!enabled))
                .tooltip(crate::kit::tip(name))
                .relative()
                .child(probe(id))
                .when(enabled, |d| {
                    d.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.move_match(previous, window, cx);
                    }))
                });
            let pane = pane.clone();
            let press = move |window: &mut Window, cx: &mut App| {
                pane.update(cx, |this, cx| this.move_match(previous, window, cx))
            };
            focus_stop(button, &stops[usize::from(!previous)], enabled, press, window, cx)
        };
        Some(
            div()
                .id("comparison-find")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(4.))
                .bg(palette.panel_bg)
                .border_b_1()
                .border_color(palette.line)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "enter"
                        && key.modifiers.shift
                        && !key.modifiers.control
                        && !key.modifiers.platform
                        && !key.modifiers.alt
                    {
                        this.move_match(true, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    field_frame(&bar.input, Some(ic::SEARCH), window, cx).flex_1().min_w_0().child(
                        div()
                            .id("find-status")
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .a11y(A11y::status(status.clone(), LiveSetting::Polite))
                            .child(status),
                    ),
                )
                .child(step(true, cx))
                .child(step(false, cx))
                .child(focus_stop(
                    icon_button_named(
                        "find:close",
                        "Close find (Esc)",
                        ic::CLOSE,
                        16.,
                        28.,
                        palette.text_muted,
                        palette.row_hover,
                        palette.text,
                        4.,
                    )
                    .relative()
                    .child(probe("find:close"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_find(window, cx))),
                    &bar.stops[2],
                    true,
                    move |window, cx| pane.update(cx, |this, cx| this.close_find(window, cx)),
                    window,
                    cx,
                )),
        )
    }
}
#[cfg(any(test, feature = "selfcheck"))]
mod tests {
    use std::time::Duration;

    use crate::controls::a11y::testing::A11yTree;
    use crate::views::test_support::{Sandbox, ViewHarness, primary};
    use gpui::{Role, TestAppContext};

    type Position = (usize, usize, usize);

    fn shown(view: &mut ViewHarness) -> (String, Option<Position>) {
        view.advance(Duration::from_millis(100));
        assert!(view.wait_until(|workspace, cx| !workspace.changes_comparison().unwrap().read(cx).finding()));
        view.read(|workspace, cx| {
            let comparison = workspace.changes_comparison().unwrap().read(cx);
            let hits = &comparison.find.as_ref().unwrap().hits;
            (hits.status(), hits.current().map(|hit| (hit.pane, hit.row, hit.start)))
        })
    }

    #[sgd_selfcheck_macros::view_test]
    fn find_follows_the_active_pane_wraps_and_returns_focus(cx: &mut TestAppContext) {
        let sandbox = Sandbox::new("view_find");
        let checkout = sandbox.repository("orchard", &[("tree.txt", "pear\nold apple\n")]);
        sandbox.write(&checkout, "tree.txt", "pear\nnew apple apple\n");
        let mut view = ViewHarness::open(cx, &checkout);
        assert!(
            view.wait_until(|workspace, cx| workspace
                .changes_comparison()
                .unwrap()
                .read(cx)
                .document_rows(cx)
                .is_some())
        );
        view.press("f6");
        view.press(&format!("{}-f", primary()));
        let tree = A11yTree::of(&mut view.cx);
        assert_eq!(tree.focused().map(|node| node.name()), Some("Find in comparison"));
        view.cx.simulate_input("APPLE");
        assert_eq!(shown(&mut view), ("1 / 3".into(), Some((0, 1, 4))));
        view.press("enter");
        assert_eq!(shown(&mut view), ("2 / 3".into(), Some((1, 1, 4))));
        view.press("shift-enter");
        assert_eq!(shown(&mut view).0, "1 / 3");
        view.click("find:previous");
        assert_eq!(shown(&mut view), ("3 / 3".into(), Some((1, 1, 10))));
        view.press("f3");
        assert_eq!(shown(&mut view).0, "1 / 3");
        view.press("shift-f3");
        assert_eq!(shown(&mut view).0, "3 / 3");
        view.press("escape");
        view.draw();
        assert!(view.bounds("find:next").is_none());
        let tree = A11yTree::of(&mut view.cx);
        tree.expect(Role::Group, "Comparison");
        assert_eq!(tree.focused().map(|node| node.name()), Some("Comparison"));
    }

    #[sgd_selfcheck_macros::view_test]
    fn tab_reaches_the_find_bar_s_buttons(cx: &mut TestAppContext) {
        let sandbox = Sandbox::new("view_find_tab");
        let checkout = sandbox.repository("orchard", &[("tree.txt", "pear\nold apple\n")]);
        sandbox.write(&checkout, "tree.txt", "pear\nnew apple apple\n");
        let mut view = ViewHarness::open(cx, &checkout);
        assert!(
            view.wait_until(|workspace, cx| workspace
                .changes_comparison()
                .unwrap()
                .read(cx)
                .document_rows(cx)
                .is_some())
        );
        view.press("f6");
        view.press(&format!("{}-f", primary()));
        view.cx.simulate_input("apple");
        assert_eq!(shown(&mut view).0, "1 / 3");
        let buttons = ["find:previous", "find:next", "find:close"];
        for wanted in buttons {
            view.press("tab");
            assert_eq!(view.ringed(&buttons), Some(wanted));
        }
        view.press("shift-tab");
        view.press("enter");
        assert_eq!(shown(&mut view).0, "2 / 3", "Enter on Next");
        // (a move gives the field the keyboard again)
        assert!(view.tab_to("Close find (Esc)"));
        view.press("space");
        view.draw();
        assert!(view.bounds("find:next").is_none(), "Space on Close");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_new_query_layout_or_file_replaces_the_old_matches(cx: &mut TestAppContext) {
        let sandbox = Sandbox::new("view_find_replace");
        let checkout = sandbox.repository("orchard", &[("a.txt", "old\n"), ("b.txt", "old\n")]);
        sandbox.write(&checkout, "a.txt", "apple\n");
        sandbox.write(&checkout, "b.txt", "pear\n");
        let mut view = ViewHarness::open(cx, &checkout);
        assert!(
            view.wait_until(|workspace, cx| workspace
                .changes_comparison()
                .unwrap()
                .read(cx)
                .document_rows(cx)
                .is_some())
        );
        view.click("toolbar:find");
        view.cx.simulate_input("old");
        view.press(&format!("{}-a", primary()));
        view.cx.simulate_input("apple");
        assert_eq!(shown(&mut view).1.unwrap().0, 1);
        view.click("layout:unified");
        assert_eq!(shown(&mut view).1.unwrap().0, 0);
        view.click("unstaged:1");
        assert!(view.wait_until(|workspace, cx| {
            let pane = workspace.changes_comparison().unwrap().read(cx);
            pane.workflow.read(cx).document().is_some_and(|shown| shown.request.path == "b.txt")
        }));
        assert_eq!(shown(&mut view), ("No matches".into(), None));
        view.click("find:close");
        assert!(view.bounds("find:next").is_none());
    }
}
