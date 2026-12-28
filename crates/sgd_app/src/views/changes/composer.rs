//! The composer under the lists: the message box with its expand button, the summary hint, the identity chip, the Commit
//! button (`commit_button.rs`) and the unpushed-commit strip with Undo. Port of `Views/ComposerView.axaml(.cs)` over
//! `sgd_workspace::shell::ComposerViewModel`.
//!
//! An entity of its own because it owns the message editor (a `controls::TextArea`), the identity picker and the focus
//! of the chip. The editor and the view model follow each other: typing calls `set_message`, and a message that changes
//! elsewhere (another checkout's draft, a commit that clears it, the expanded editor) is put in the box when the
//! composer draws. Primary+Enter commits from the box: the key reaches the window's shortcut router, which runs
//! `changes.commit` (C#'s window did not match "Primary+Enter" and the composer handled it itself).
//!
//! Hidden while Git is stopped on a picked commit (`CherryPickBanner::owns_commit`): Continue is the one way to commit.

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, prelude::*,
    px,
};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::shell::{ComposerEvent, ComposerViewModel, ShellViewModel};
use sgd_workspace::workflow::CherryPickBanner;

use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::focus_stop;
use crate::controls::menu::CommandMenu;
use crate::controls::text_area::AreaHeight;
use crate::controls::{TextArea, TextAreaEvent};
use crate::kit::{ic, icon, icon_button, tip};
use crate::palette::Palette;
use crate::views::command::{BindCommand as _, command, execute};
use crate::views::{probe::UiBounds, redraw_on};

pub struct ComposerView {
    composer: Entity<ComposerViewModel>,
    cherry_pick: Entity<CherryPickBanner>,
    area: Entity<TextArea>,
    menu: Entity<CommandMenu>,
    /// The identity chip is a tab stop: Enter and Space open the picker.
    chip_focus: FocusHandle,
    /// The expand button and the Undo of the strip, each a tab stop.
    expand_focus: FocusHandle,
    undo_focus: FocusHandle,
    /// The view model asked for the message field's focus, or for the picker: done when the composer draws.
    focus_requested: bool,
    picker_requested: bool,
    _subscriptions: Vec<Subscription>,
}

/// The message box grows with its text up to this; in a short pane it stops sooner and scrolls, so that the lists keep
/// their rows.
fn message_height(short_pane: bool) -> AreaHeight {
    AreaHeight::Between(64., if short_pane { 80. } else { 132. })
}

impl ComposerView {
    pub(super) fn set_short_pane(&mut self, short: bool, cx: &mut Context<Self>) {
        self.area.update(cx, |area, cx| area.set_height(message_height(short), cx));
    }

    pub fn new(shell: &Entity<ShellViewModel>, cx: &mut Context<Self>) -> Self {
        let composer = shell.read(cx).composer().clone();
        let cherry_pick = shell.read(cx).cherry_pick().clone();
        let changes = shell.read(cx).workspace().read(cx).changes().clone();
        let area = cx.new(|cx| {
            TextArea::new("Commit message", "Commit message", cx)
                .padding(8., 8.)
                .padding_right(32.)
                .height(message_height(false))
        });
        let menu = cx.new(|cx| CommandMenu::new("Commit identity", cx));
        let commands = shell.read(cx).commands().clone();
        let subscriptions = vec![
            redraw_on(&composer, cx),
            redraw_on(&cherry_pick, cx),
            redraw_on(&changes, cx),
            redraw_on(&commands, cx),
            redraw_on(&menu, cx),
            cx.subscribe(&area, |this, area, _: &TextAreaEvent, cx| {
                let text = area.read(cx).text().to_string();
                this.composer.update(cx, |composer, cx| composer.set_message(&text, cx));
            }),
            cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::FocusMessageRequested => {
                    this.focus_requested = true;
                    cx.notify();
                }
                ComposerEvent::IdentityPickerRequested => {
                    this.picker_requested = true;
                    cx.notify();
                }
                _ => {}
            }),
        ];
        ComposerView {
            composer,
            cherry_pick,
            area,
            menu,
            chip_focus: cx.focus_handle().tab_stop(true),
            expand_focus: cx.focus_handle().tab_stop(true),
            undo_focus: cx.focus_handle().tab_stop(true),
            focus_requested: false,
            picker_requested: false,
            _subscriptions: subscriptions,
        }
    }

    /// The open identity picker (tests).
    pub fn picker(&self) -> &Entity<CommandMenu> {
        &self.menu
    }

    /// Opens the picker over the chip: Automatic, App default, the saved profiles, then Edit identities…, the current
    /// choice checked.
    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = UiBounds::of(cx).get("composer:identity") else { return };
        let entries = super::identity_picker::entries(&self.composer, cx);
        self.menu
            .update(cx, |menu, cx| menu.open_custom(target.origin, gpui::Anchor::BottomLeft, &entries, window, cx));
    }

    fn on_chip_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            cx.stop_propagation();
            execute(changes_commands::CHOOSE_IDENTITY, window, cx);
        }
    }
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.cherry_pick.read(cx).owns_commit() {
            return div().into_any_element();
        }
        let palette = *Palette::get(cx);
        // The message in the box follows the view model.
        let (message, summary_long, summary_hint) = {
            let composer = self.composer.read(cx);
            (composer.message().to_string(), composer.is_summary_long(), composer.summary_hint())
        };
        self.area.update(cx, |area, cx| area.sync_text(&message, cx));
        if std::mem::take(&mut self.focus_requested) {
            let handle = self.area.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        if std::mem::take(&mut self.picker_requested) {
            // The chip's bounds are those of the last frame: open once this frame's update is done.
            let this = cx.entity();
            window.defer(cx, move |window, cx| {
                this.update(cx, |this, cx| this.open_picker(window, cx));
            });
        }

        let composer = self.composer.read(cx);
        let (name, initials, has_identity) =
            (composer.identity_name(), composer.identity_initials(), composer.has_identity());
        let (identity_tip, identity_name) = (composer.identity_tooltip(), composer.identity_accessible_name());
        let pending = composer.pending_commit().cloned();
        let pending_caption = composer.pending_caption(cx);
        let (pending_tip, undo_tip) = (composer.pending_tooltip(), composer.undo_tooltip(cx));
        let chip_focused = self.chip_focus.is_focused(window) && window.last_input_was_keyboard();
        let picker_open = self.menu.read(cx).is_open();
        let expand = command(changes_commands::EXPAND_EDITOR, cx);
        let undo = command(changes_commands::UNDO_LAST_COMMIT, cx);

        // The menu is a sibling of the content, outside its gaps.
        div()
            .flex_none()
            .w_full()
            .child(
                div()
                    .w_full()
                    .p(px(8.))
                    .border_t_1()
                    .border_color(palette.line)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div().relative().w_full().child(self.area.clone()).child(
                                    div().absolute().top(px(4.)).right(px(4.)).child(focus_stop(
                                        icon_button(
                                            "expand-editor",
                                            ic::EXPAND,
                                            13.,
                                            22.,
                                            palette.text_muted,
                                            palette.row_hover,
                                            palette.text,
                                            4.,
                                        )
                                        .a11y({
                                            let mut spec =
                                                A11y::button(expand.label.clone()).help(expand.description.clone());
                                            if let Some(gesture) = expand.gesture.clone() {
                                                spec = spec.shortcut(gesture);
                                            }
                                            spec
                                        })
                                        .bind_command(changes_commands::EXPAND_EDITOR, cx)
                                        .child(super::corner_probe("composer:expand")),
                                        &self.expand_focus,
                                        expand.enabled,
                                        |window, cx| {
                                            execute(changes_commands::EXPAND_EDITOR, window, cx);
                                        },
                                        window,
                                        cx,
                                    )),
                                ),
                            )
                            .when(summary_long, |d| {
                                d.child(
                                    div()
                                        .id("summary-hint")
                                        .ml(px(2.))
                                        .text_size(px(11.))
                                        .text_color(palette.warning)
                                        .tooltip(tip("A summary of 72 characters or fewer reads best in logs"))
                                        .child(a11y::text("summary-hint-text", summary_hint)),
                                )
                            }),
                    )
                    // The identity on its own row, left-aligned; its name trims only when it is longer than the row.
                    .child(
                        div()
                            .id("identity-chip")
                            .a11y(A11y::button(identity_name).expanded(picker_open))
                            .track_focus(&self.chip_focus)
                            .on_key_down(cx.listener(Self::on_chip_key))
                            .relative()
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
                            .tooltip(tip(identity_tip))
                            .on_click(cx.listener(|_, _, window, cx| {
                                execute(changes_commands::CHOOSE_IDENTITY, window, cx);
                            }))
                            .child(super::corner_probe("composer:identity"))
                            .when(chip_focused, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(-2.))
                                        .left(px(-2.))
                                        .right(px(-2.))
                                        .bottom(px(-2.))
                                        .rounded(px(8.))
                                        .border(px(1.5))
                                        .border_color(palette.focus_ring),
                                )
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
                    .child(super::commit_button::commit_button(&self.composer, &palette, cx))
                    .children(pending.map(|pending| {
                        div()
                            .id("pending-strip")
                            .flex()
                            .flex_row()
                            .items_center()
                            .rounded(px(6.))
                            .bg(palette.panel_alt_bg)
                            .pl(px(8.))
                            .pr(px(4.))
                            .py(px(5.))
                            .tooltip(tip(pending_tip))
                            .child(div().mr(px(8.)).child(icon(ic::ARROW_UP, 14., palette.text_muted)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .child(a11y::text(("pending-subject", 0usize), pending.subject.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(palette.text_muted)
                                            .child(a11y::text(("pending-caption", 0usize), pending_caption)),
                                    ),
                            )
                            .child(focus_stop(
                                icon_button(
                                    "undo-commit",
                                    ic::UNDO,
                                    14.,
                                    22.,
                                    if undo.enabled { palette.text_muted } else { palette.text_disabled },
                                    palette.row_hover,
                                    palette.text,
                                    4.,
                                )
                                .a11y(A11y::button("Undo the latest local commit").disabled(!undo.enabled))
                                .tooltip(tip(undo_tip))
                                .on_click(|_, window, cx| {
                                    execute(changes_commands::UNDO_LAST_COMMIT, window, cx);
                                })
                                .child(super::corner_probe("composer:undo")),
                                &self.undo_focus,
                                undo.enabled,
                                |window, cx| {
                                    execute(changes_commands::UNDO_LAST_COMMIT, window, cx);
                                },
                                window,
                                cx,
                            ))
                    })),
            )
            .child(self.menu.clone())
            .into_any_element()
    }
}
