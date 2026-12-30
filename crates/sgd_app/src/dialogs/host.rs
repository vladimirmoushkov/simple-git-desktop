//! The dialog host: draws `DialogService::current` over a scrim, with its title, body, status and buttons, and owns the
//! keyboard and focus rules. Port of `Views/Dialogs/DialogHost.axaml(.cs)` (`DialogLayer` in `MainWindow`).
//!
//! - **Same frame:** the host subscribes to the service, builds the body view and moves focus in the update that opens
//!   the dialog, so the next frame already draws it.
//! - **Keys:** Esc cancels; Enter runs the default action unless the focused control takes Enter itself (a button, a
//!   multi-line text area, an open drop-down); Tab and Shift+Tab stay inside the dialog; clicks on the scrim do nothing
//!   (no light dismiss: a half-filled form must not vanish).
//! - **Focus:** moves to Cancel for a destructive dialog (`DialogDefault::Cancel`), else to the first enabled field of
//!   the body, else the primary button, else Cancel; returns to where it was when the last dialog closes; a dialog
//!   opened over another gives focus back to the one under it.
//! - **Body views:** a dialog type with its own body is built in `build_body` (C#: the `DataTemplate`s of the host
//!   and `DialogViews.Register`); form dialogs share `FormView`.
//! - **Accessibility:** the card is a modal dialog named by its title (C#: the surface's `AutomationProperties.Name`),
//!   busy while work runs; the title is a heading and the subtitle text. Focus moves into the dialog as it opens, so a
//!   reader announces the dialog and the focused field. The footer's error is an assertive live region (C#:
//!   `LiveSetting="Assertive"`); the busy and loading lines are text.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Entity, EntityId, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, canvas, div, point, px,
};
use sgd_workspace::dialogs::{AnyDialog, DialogDefault, DialogService, DialogServiceEvent};

use super::{ModalOpen, ReturnFocusInstead};
use crate::controls::a11y::{self, A11y, AccessibleExt as _, LiveSetting};
use crate::controls::button::{clear_host_ring, focus_with_ring, tab_moved_focus};
use crate::controls::{Button, ButtonKind, scroll_thumb};
use crate::kit::Reveal;
use crate::palette::Palette;

actions!(sg_dialog, [Cancel, Activate, FocusNext, FocusPrevious]);

/// Esc, Enter and Tab for whatever has focus inside a dialog. Controls with their own Enter, Esc or Tab (buttons, the
/// text area, an open drop-down, the single-line fields) bind it in a deeper context and shadow these.
pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some("SgDialog")),
        KeyBinding::new("enter", Activate, Some("SgDialog")),
        KeyBinding::new("tab", FocusNext, Some("SgDialog")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("SgDialog")),
    ]);
}

type FirstFocus = Rc<dyn Fn(&App) -> Option<FocusHandle>>;

/// The body of one dialog: its view and where focus starts.
#[derive(Clone)]
pub struct DialogBody {
    pub view: AnyView,
    first_focus: FirstFocus,
}

impl DialogBody {
    /// `first_focus` names the first field a keyboard user reaches (None: the dialog has no field).
    pub fn new<V: Render>(view: Entity<V>, first_focus: impl Fn(&V, &App) -> Option<FocusHandle> + 'static) -> Self {
        let reader = view.clone();
        Self { view: view.into(), first_focus: Rc::new(move |cx| first_focus(reader.read(cx), cx)) }
    }

    /// A body with nothing to focus.
    pub fn plain<V: Render>(view: Entity<V>) -> Self {
        Self::new(view, |_, _| None)
    }
}

pub struct DialogHost {
    service: Entity<DialogService>,
    shown: Option<AnyDialog>,
    /// The bodies of the dialogs that are open (one shown, the others covered), by dialog.
    pub(super) bodies: HashMap<EntityId, (AnyDialog, DialogBody)>,
    return_focus: Option<FocusHandle>,
    covered_focus: HashMap<EntityId, Option<FocusHandle>>,
    surface: FocusHandle,
    cancel_button: FocusHandle,
    secondary_button: FocusHandle,
    primary_button: FocusHandle,
    scroll: ScrollHandle,
    /// Where a dialog with another one over it was scrolled to.
    covered_scroll: HashMap<EntityId, Point<Pixels>>,
    _subscription: Subscription,
}

impl DialogHost {
    pub fn new(service: Entity<DialogService>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe_in(&service, window, |this, _, _: &DialogServiceEvent, window, cx| {
            this.on_changed(window, cx);
        });
        let mut host = Self {
            service,
            shown: None,
            bodies: HashMap::new(),
            return_focus: None,
            covered_focus: HashMap::new(),
            surface: cx.focus_handle(),
            cancel_button: cx.focus_handle().tab_stop(true),
            secondary_button: cx.focus_handle().tab_stop(true),
            primary_button: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            covered_scroll: HashMap::new(),
            _subscription: subscription,
        };
        if host.service.read(cx).is_open() {
            host.on_changed(window, cx);
        }
        host
    }

    /// The dialog on screen.
    pub fn shown(&self) -> Option<&AnyDialog> {
        self.shown.as_ref()
    }

    /// Where Tab stays: the dialog's surface (a test checks that focus is inside it).
    pub fn surface(&self) -> &FocusHandle {
        &self.surface
    }

    fn on_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.service.read(cx).current().cloned();
        let focused = window.focused(cx);
        match (&self.shown, &next) {
            (None, Some(_)) => {
                self.return_focus = focused;
                cx.set_global(ReturnFocusInstead(None));
            }
            (Some(previous), Some(next))
                if previous.entity_id() != next.entity_id() && !previous.state(cx).is_closed() =>
            {
                // A dialog opened over this one: remember where its focus was.
                self.covered_focus.insert(previous.entity_id(), focused);
                self.covered_scroll.insert(previous.entity_id(), self.scroll.offset());
            }
            _ => {}
        }
        // Another dialog starts at its top, not where the last one was scrolled to.
        if next.as_ref().map(|d| d.entity_id()) != self.shown.as_ref().map(|d| d.entity_id()) {
            let was = next.as_ref().and_then(|next| self.covered_scroll.remove(&next.entity_id()));
            self.scroll.set_offset(was.unwrap_or_default());
        }
        cx.set_global(ModalOpen(next.is_some()));
        if next.as_ref().map(|d| d.entity_id()) != self.shown.as_ref().map(|d| d.entity_id()) {
            crate::kit::set_dialog_opened(next.as_ref().map(|_| window.mouse_position()), cx);
        }
        self.shown = next.clone();
        self.bodies.retain(|_, (dialog, _)| !dialog.state(cx).is_closed());
        self.covered_focus.retain(|id, _| self.bodies.contains_key(id));
        self.covered_scroll.retain(|id, _| self.bodies.contains_key(id));
        match next {
            Some(dialog) => {
                if !self.bodies.contains_key(&dialog.entity_id())
                    && let Some(body) = super::bodies::build_body(&dialog, &self.scroll, cx)
                {
                    self.bodies.insert(dialog.entity_id(), (dialog.clone(), body));
                }
                match self.covered_focus.remove(&dialog.entity_id()).flatten() {
                    Some(handle) => window.focus(&handle, cx),
                    None => self.focus_initial(&dialog, window, cx),
                }
            }
            None => {
                let instead = cx.try_global::<ReturnFocusInstead>().and_then(|instead| instead.0.clone());
                if let Some(handle) = self.return_focus.take().map(|handle| instead.unwrap_or(handle)) {
                    window.focus(&handle, cx);
                }
            }
        }
        cx.notify();
    }

    /// Cancel for a destructive dialog, else the first enabled field, else the primary button, else Cancel.
    fn focus_initial(&self, dialog: &AnyDialog, window: &mut Window, cx: &mut App) {
        let (default_cancel, has_cancel) = {
            let state = dialog.state(cx);
            (state.default_button() == DialogDefault::Cancel, state.has_cancel())
        };
        if default_cancel && has_cancel {
            focus_with_ring(&self.cancel_button, window, cx);
            return;
        }
        let field = self.bodies.get(&dialog.entity_id()).and_then(|(_, body)| (body.first_focus)(cx));
        if let Some(handle) = field {
            focus_with_ring(&handle, window, cx);
        } else if dialog.can_accept(cx) {
            focus_with_ring(&self.primary_button, window, cx);
        } else if has_cancel {
            focus_with_ring(&self.cancel_button, window, cx);
        } else {
            focus_with_ring(&self.primary_button, window, cx);
        }
    }

    /// Moves focus along the tab order and keeps it inside the dialog: the window's own tab stops (the search boxes
    /// behind the scrim) are walked past.
    fn move_focus(&self, backwards: bool, window: &mut Window, cx: &mut App) {
        for _ in 0..256 {
            if backwards {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            if self.surface.contains_focused(window, cx) {
                tab_moved_focus(window, cx);
                cx.default_global::<Reveal>().wanted = true;
                return;
            }
        }
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.shown {
            dialog.cancel(cx);
        }
    }

    fn activate(&mut self, _: &Activate, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.shown {
            dialog.activate_default(cx);
        }
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(false, window, cx);
    }

    fn focus_previous(&mut self, _: &FocusPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(true, window, cx);
    }

    fn footer_status(
        &self,
        palette: &Palette,
        busy: bool,
        busy_text: Option<SharedString>,
        loading_text: Option<SharedString>,
        error: Option<String>,
    ) -> AnyElement {
        // The busy text or the error, never both; the muted line of data still loading behind the dialog only
        // shows when neither does.
        let text = if busy {
            busy_text.map(|text| (text, false))
        } else if let Some(error) = error {
            Some((SharedString::from(error), true))
        } else {
            loading_text.map(|text| (text, false))
        };
        div()
            .flex_1()
            .min_w(px(0.))
            .mr(px(12.))
            .flex()
            .items_center()
            .text_size(px(12.))
            .children(text.filter(|(text, _)| !text.is_empty()).map(|(text, is_error)| {
                // Separate ids: a new error is a new node, which a reader announces as it appears.
                let spec = if is_error {
                    A11y::status(text.clone(), LiveSetting::Assertive)
                } else {
                    A11y::text(text.clone())
                };
                div()
                    .id(if is_error { "dialog-error" } else { "dialog-status" })
                    .a11y(spec)
                    // (without this a long sentence keeps its own width and runs under the buttons)
                    .min_w(px(0.))
                    .flex_1()
                    .relative()
                    .text_color(if is_error { palette.danger } else { palette.text_muted })
                    .child(text)
                    .child(crate::kit::probe("dialog:status"))
            }))
            .into_any_element()
    }
}

/// Painted before the body's controls: the ones after it may answer a [`Reveal`].
fn reveal_start() -> impl IntoElement {
    canvas(|_, _, cx| cx.default_global::<Reveal>().inside = true, |_, _, _, _| {}).absolute()
}

/// Painted after them: scrolls the body so that the control that answered is in sight.
fn reveal_end(scroll: ScrollHandle, host: EntityId) -> impl IntoElement {
    let prepaint = move |_: Bounds<Pixels>, _: &mut Window, cx: &mut App| {
        let reveal = cx.default_global::<Reveal>();
        let found = reveal.found.take();
        reveal.wanted = false;
        reveal.inside = false;
        let Some(control) = found else { return };
        // (room for the focus ring around it)
        let margin = px(6.);
        let view = scroll.bounds();
        let below = (control.bottom() + margin - view.bottom()).max(px(0.));
        // A control taller than the body shows its top.
        let move_up = below.min(control.top() - margin - view.top());
        if move_up.abs() < px(0.5) {
            return;
        }
        let offset = scroll.offset();
        let y = (offset.y - move_up).max(-scroll.max_offset().y).min(px(0.));
        scroll.set_offset(point(offset.x, y));
        cx.defer(move |cx| cx.notify(host));
    };
    canvas(prepaint, |_, _, _, _| {}).absolute()
}

impl Render for DialogHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(dialog) = self.shown.clone() else {
            return div().into_any_element();
        };
        let palette = *Palette::get(cx);
        let (title, subtitle, width, primary_text, cancel_text, secondary_text, destructive, busy) = {
            let state = dialog.state(cx);
            (
                state.title.clone(),
                state.has_subtitle().then(|| state.subtitle.clone()).flatten(),
                state.width,
                state.primary_text.clone(),
                state.cancel_text.clone(),
                state.secondary_text.clone(),
                state.destructive,
                state.is_busy(),
            )
        };
        let (busy_text, loading_text, error) = {
            let state = dialog.state(cx);
            (
                state.busy_text().cloned(),
                (state.is_loading() || state.loading_text().is_some()).then(|| state.loading_text().cloned()).flatten(),
                state.has_error().then(|| state.error.clone()).flatten(),
            )
        };
        let can_accept = dialog.can_accept(cx);
        // A Cancel button that went while the dialog was open (a question that became a refusal) had the focus:
        // without this, no key would reach the dialog.
        if cancel_text.is_none() && self.cancel_button.is_focused(window) {
            cx.defer_in(window, |this, window, cx| focus_with_ring(&this.primary_button, window, cx));
        }
        let scrolled = self.scroll.offset().y.abs() > px(0.5);
        let body = self.bodies.get(&dialog.entity_id()).map(|(_, body)| body.view.clone());
        let status = self.footer_status(&palette, busy, busy_text, loading_text, error);

        let cancel = cancel_text.map(|text| {
            let dialog = dialog.clone();
            Button::new("dialog-cancel", text)
                .focus(&self.cancel_button)
                .min_width(80.)
                .on_press(move |_, cx| dialog.cancel(cx))
        });
        let secondary = secondary_text.map(|text| {
            let dialog = dialog.clone();
            Button::new("dialog-secondary", text)
                .focus(&self.secondary_button)
                .min_width(80.)
                .enabled(!busy)
                .on_press(move |_, cx| dialog.accept_secondary(cx))
        });
        let primary = {
            let dialog = dialog.clone();
            Button::new("dialog-primary", primary_text)
                .kind(if destructive { ButtonKind::Danger } else { ButtonKind::Primary })
                .focus(&self.primary_button)
                .min_width(80.)
                .enabled(can_accept)
                .on_press(move |_, cx| dialog.accept(cx))
        };

        let card = div()
            .id("dialog-card")
            .key_context("SgDialog")
            .track_focus(&self.surface)
            .a11y(A11y::dialog(title.clone()).modal().busy(busy))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_previous))
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .max_w_full()
            .max_h_full()
            .bg(palette.raised_bg)
            .border_1()
            .border_color(palette.popup_line)
            .rounded(px(8.))
            .overflow_hidden()
            .text_color(palette.text)
            .text_size(px(13.))
            // Header: the title (16 px, semibold) and the muted subtitle.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .pl(px(20.))
                    .pr(px(20.))
                    .pt(px(18.))
                    .pb(px(12.))
                    .child(
                        div()
                            .id("dialog-title")
                            .a11y(A11y::heading(title.clone(), 1))
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .children(subtitle.map(|text| {
                        div()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(a11y::text("dialog-subtitle", text))
                    })),
            )
            // The gap under the header stays put; a hairline appears once the body has scrolled under it.
            .child(div().flex_none().h(px(1.)).w_full().bg(if scrolled {
                palette.line
            } else {
                gpui::transparent_black()
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .max_h(px(520.))
                    .flex()
                    .flex_col()
                    .child(crate::kit::probe("dialog:body"))
                    .child(
                        div()
                            .id("dialog-body")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(reveal_start())
                            .child(div().mx(px(20.)).mt(px(2.)).mb(px(14.)).children(body))
                            .child(reveal_end(self.scroll.clone(), cx.entity_id())),
                    )
                    .children(scroll_thumb(&self.scroll, &palette)),
            )
            // Footer: status on the left, buttons on the right.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_end()
                    .px(px(20.))
                    .py(px(12.))
                    .bg(palette.panel_bg)
                    // (the card does not clip its children to its round corners: the card's radius less its border)
                    .rounded_bl(px(7.))
                    .rounded_br(px(7.))
                    .border_t_1()
                    .border_color(palette.line)
                    .child(status)
                    .child(
                        div()
                            .relative()
                            .child(crate::kit::probe("dialog:buttons"))
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .flex_none()
                            .children(cancel)
                            .children(secondary)
                            .child(primary),
                    ),
            );

        // The scrim; clicks on it do nothing.
        div()
            .id("dialog-scrim")
            // Whatever is clicked, focus stays in the dialog: the window's own focusable ancestors must not take it
            // (a control that is clicked focuses itself in its own handler). A click on the scrim does nothing.
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                clear_host_ring(cx);
                window.prevent_default();
                if !this.surface.contains_focused(window, cx) {
                    window.focus(&this.surface, cx);
                }
            }))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(palette.scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .child(card)
            .into_any_element()
    }
}

#[cfg(any(test, feature = "selfcheck"))]
mod tests {
    use std::cell::Cell;
    use std::collections::HashSet;

    use gpui::{AppContext as _, Role, TestAppContext, VisualTestContext};
    use sgd_workspace::dialogs::{ConfirmationDialog, DialogModel as _, FormModel as _};

    use crate::controls::a11y::testing::A11yTree;
    use sgd_workspace::header::{NewBranchDialog, SwitchWithChangesDialog};

    use super::*;

    struct Fixture {
        service: Entity<DialogService>,
        host: Entity<DialogHost>,
        cx: &'static mut VisualTestContext,
    }

    fn fixture(cx: &mut TestAppContext) -> Fixture {
        cx.update(|cx| {
            cx.set_global(Palette::light());
            crate::text_input::bind_keys(cx);
            crate::controls::bind_keys(cx);
            crate::dialogs::bind_keys(cx);
        });
        let service = cx.new(|_| DialogService::new());
        let shared = service.clone();
        let (host, visual) = cx.add_window_view(move |window, cx| DialogHost::new(shared, window, cx));
        // The window outlives the test body; the context is borrowed from it.
        let visual: &'static mut VisualTestContext = Box::leak(Box::new(visual.clone()));
        Fixture { service, host, cx: visual }
    }

    fn done(cx: &mut VisualTestContext, completion: sgd_workspace::dialogs::Completion) -> Rc<Cell<Option<bool>>> {
        let result = Rc::new(Cell::new(None));
        let slot = result.clone();
        cx.update(|_, cx| cx.spawn(async move |_| slot.set(Some(completion.await))).detach());
        result
    }

    fn new_branch(fixture: &mut Fixture) -> Entity<NewBranchDialog> {
        let dialog = fixture.cx.new(|_| NewBranchDialog::new("demo", Some("0123456789abcdef"), HashSet::new()));
        let service = fixture.service.clone();
        let shown = dialog.clone();
        fixture.cx.update(move |_, cx| {
            service.update(cx, |service, cx| service.show(shown, cx));
        });
        dialog
    }

    fn focused_is(fixture: &mut Fixture, handle: &FocusHandle) -> bool {
        fixture.cx.update(|window, _| handle.is_focused(window))
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_dialog_is_in_the_window_in_the_update_that_opens_it(cx: &mut TestAppContext) {
        let f = fixture(cx);
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_none()));
        let service = f.service.clone();
        let host = f.host.clone();
        f.cx.update(|_, cx| {
            let dialog = cx.new(|_| NewBranchDialog::new("demo", None, HashSet::new()));
            service.update(cx, |service, cx| service.show(dialog, cx));
        });
        // No frame and no executor turn in between: the host already has the dialog and its body.
        host.read_with(f.cx, |host, _| {
            assert!(host.shown().is_some());
            assert_eq!(host.bodies.len(), 1);
        });
    }

    #[sgd_selfcheck_macros::view_test]
    fn focus_starts_in_the_first_field_and_typing_reaches_it(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        let first = f.host.read_with(f.cx, |host, cx| {
            let (_, body) = host.bodies.values().next().unwrap();
            (body.first_focus)(cx).unwrap()
        });
        assert!(focused_is(&mut f, &first));
        f.cx.simulate_input("feature/x");
        assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.name_text()), "feature/x");
    }

    /// Tab into a one-line field selects what is in it: typing replaces it, and a further Tab leaves it as it is.
    #[sgd_selfcheck_macros::view_test]
    fn tab_into_a_field_selects_its_text(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        let first =
            f.host.read_with(f.cx, |host, cx| (host.bodies.values().next().unwrap().1.first_focus)(cx).unwrap());
        let name = |f: &mut Fixture| dialog.read_with(f.cx, |dialog, _| dialog.name_text().to_string());
        f.cx.simulate_input("feature/x");
        // (as after a click into it: the ring is gone, which the opening of the dialog gave this field)
        f.cx.update(|_, cx| clear_host_ring(cx));
        // Round the dialog once, back to the field.
        let round = |f: &mut Fixture| {
            for _ in 0..32 {
                f.cx.simulate_keystrokes("tab");
                f.cx.run_until_parked();
                if focused_is(f, &first) {
                    return;
                }
            }
            panic!("Tab never came back to the first field");
        };
        round(&mut f);
        round(&mut f);
        assert_eq!(name(&mut f), "feature/x");
        f.cx.simulate_input("y");
        assert_eq!(name(&mut f), "y");
    }

    #[sgd_selfcheck_macros::view_test]
    fn enter_accepts_when_the_default_button_is_enabled(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        // Nothing typed: the primary button is disabled and Enter does nothing.
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_some()));
        f.cx.simulate_input("feature/x");
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_none()), "the dialog closes");
        assert!(dialog.read_with(f.cx, |dialog, _| dialog.dialog().outcome().is_some()));
    }

    #[sgd_selfcheck_macros::view_test]
    fn enter_on_a_confirmation_accepts_and_escape_cancels(cx: &mut TestAppContext) {
        let f = fixture(cx);
        let service = f.service.clone();
        let completion = f.cx.update(|_, cx| {
            service.update(cx, |service, cx| service.confirm("Sync", "Pull now?", None, "Pull", false, cx))
        });
        let accepted = done(f.cx, completion);
        f.cx.run_until_parked();
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(accepted.get(), Some(true));

        let completion = f.cx.update(|_, cx| {
            service.update(cx, |service, cx| service.confirm("Sync", "Pull now?", None, "Pull", false, cx))
        });
        let cancelled = done(f.cx, completion);
        f.cx.run_until_parked();
        f.cx.simulate_keystrokes("escape");
        f.cx.run_until_parked();
        assert_eq!(cancelled.get(), Some(false));
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_none()));
    }

    /// (the question before an undo in a sparse checkout can name hundreds of files)
    #[sgd_selfcheck_macros::view_test]
    fn a_confirmation_with_hundreds_of_files_scrolls_and_keeps_its_buttons_in_the_window(cx: &mut TestAppContext) {
        let f = fixture(cx);
        f.cx.simulate_resize(gpui::size(px(1040.), px(608.)));
        let files: Vec<String> = (0..500)
            .map(|n| format!("out/a-long-folder-name/another-one/a-file-with-a-long-name-{n:03}.txt"))
            .collect();
        let service = f.service.clone();
        f.cx.update(|_, cx| {
            service.update(cx, |service, cx| {
                service.confirm("Undo", "The files:", Some(files.join("\n").into()), "Undo anyway", true, cx)
            });
        });
        f.cx.run_until_parked();
        let buttons = f.cx.update(|_, cx| crate::kit::UiBounds::of(cx).get("dialog:buttons")).expect("the buttons");
        assert!(buttons.bottom() <= px(608.), "the buttons are below the window: {buttons:?}");
        let hidden = f.host.read_with(f.cx, |host, _| host.scroll.max_offset().y);
        assert!(hidden > px(1000.), "the list does not scroll: {hidden:?}");
    }

    /// (a small window: the lower fields of a dialog are under the edge of its body until the keyboard reaches them)
    #[sgd_selfcheck_macros::view_test]
    fn the_body_scrolls_to_the_control_the_keyboard_moved_to(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        f.cx.simulate_resize(gpui::size(px(1040.), px(200.)));
        new_branch(&mut f);
        f.cx.run_until_parked();
        let (at, hidden) = f.host.read_with(f.cx, |host, _| (host.scroll.offset().y, host.scroll.max_offset().y));
        assert_eq!(at, px(0.));
        assert!(hidden > px(30.), "the body does not scroll: {hidden:?}");
        let mut lowest = px(0.);
        for _ in 0..6 {
            f.cx.simulate_keystrokes("tab");
            f.cx.run_until_parked();
            lowest = lowest.min(f.host.read_with(f.cx, |host, _| host.scroll.offset().y));
        }
        assert!(lowest < px(-10.), "the body did not follow the keyboard down: {lowest:?}");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_destructive_dialog_starts_on_cancel(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let service = f.service.clone();
        let completion = f.cx.update(|_, cx| {
            service.update(cx, |service, cx| {
                service.confirm("Delete", "Delete the worktree?", Some("C:/demo/wt".into()), "Delete", true, cx)
            })
        });
        let result = done(f.cx, completion);
        f.cx.run_until_parked();
        let cancel = f.host.read_with(f.cx, |host, _| host.cancel_button.clone());
        assert!(focused_is(&mut f, &cancel));
        // Enter runs the default (Cancel), not the destructive primary.
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(false));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_destructive_dialog_rings_its_cancel_button_until_a_click(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let service = f.service.clone();
        let completion = f.cx.update(|_, cx| {
            service.update(cx, |service, cx| {
                service.confirm("Delete", "Delete the worktree?", Some("C:/demo/wt".into()), "Delete", true, cx)
            })
        });
        let _result = done(f.cx, completion);
        f.cx.run_until_parked();
        let cancel = f.host.read_with(f.cx, |host, _| host.cancel_button.clone());
        assert!(focused_is(&mut f, &cancel));
        // C# focuses with NavigationMethod.Tab: the ring shows although no key was pressed.
        let ring =
            |f: &mut Fixture| f.cx.update(|window, cx| crate::controls::button::ring_visible(&cancel, window, cx));
        assert!(!f.cx.update(|window, _| window.last_input_was_keyboard()));
        assert!(ring(&mut f), "the ring shows on the button the dialog focused");
        f.cx.simulate_click(gpui::point(gpui::px(4.), gpui::px(4.)), gpui::Modifiers::none());
        f.cx.run_until_parked();
        assert!(!ring(&mut f), "a click ends it");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_prefilled_field_is_selected_when_the_dialog_focuses_it(cx: &mut TestAppContext) {
        let f = fixture(cx);
        let tree = sgd_core::Worktree {
            path: std::path::PathBuf::from("C:/demo-wt/feature"),
            head: None,
            branch: Some("feature".into()),
            is_main: false,
            is_bare: false,
            is_detached: false,
            is_locked: false,
            lock_reason: None,
            is_prunable: false,
            prune_reason: None,
            removal_pending: false,
        };
        let dialog = f.cx.new(|_| sgd_workspace::header::MoveWorktreeDialog::new(tree));
        let service = f.service.clone();
        let shown = dialog.clone();
        f.cx.update(move |_, cx| {
            service.update(cx, |service, cx| service.show(shown, cx));
        });
        f.cx.run_until_parked();
        // Typing replaces the selected text, as in Avalonia.
        f.cx.simulate_input("D:/other");
        let target = dialog.read_with(f.cx, |dialog, _| dialog.target);
        assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.form().text(target).to_string()), "D:/other");
    }

    #[sgd_selfcheck_macros::view_test]
    fn tab_moves_through_the_dialog_and_stays_inside(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let _dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        f.cx.simulate_input("feature/x");
        let (field, cancel, primary) = f.host.read_with(f.cx, |host, cx| {
            let (_, body) = host.bodies.values().next().unwrap();
            ((body.first_focus)(cx).unwrap(), host.cancel_button.clone(), host.primary_button.clone())
        });
        assert!(focused_is(&mut f, &field));
        f.cx.simulate_keystrokes("tab");
        assert!(focused_is(&mut f, &cancel));
        f.cx.simulate_keystrokes("tab");
        assert!(focused_is(&mut f, &primary));
        f.cx.simulate_keystrokes("tab");
        assert!(focused_is(&mut f, &field), "Tab wraps around inside the dialog");
        f.cx.simulate_keystrokes("shift-tab");
        assert!(focused_is(&mut f, &primary), "Shift+Tab goes back");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_disabled_primary_button_is_skipped_by_tab(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let _dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        let (field, cancel) = f.host.read_with(f.cx, |host, cx| {
            let (_, body) = host.bodies.values().next().unwrap();
            ((body.first_focus)(cx).unwrap(), host.cancel_button.clone())
        });
        f.cx.simulate_keystrokes("tab");
        assert!(focused_is(&mut f, &cancel));
        f.cx.simulate_keystrokes("tab");
        assert!(focused_is(&mut f, &field));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_dialog_over_another_returns_to_it_when_closed(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let service = f.service.clone();
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        f.cx.simulate_input("feature/x");
        let field = f.host.read_with(f.cx, |host, cx| {
            let (_, body) = host.bodies.values().next().unwrap();
            (body.first_focus)(cx).unwrap()
        });
        let top = f.cx.update(|_, cx| {
            let top = cx.new(|_| ConfirmationDialog::new("Discard", "Discard the name?", None, "Discard", false));
            service.update(cx, |service, cx| service.show_over(top.clone(), cx));
            top
        });
        f.cx.run_until_parked();
        let shown = f.host.read_with(f.cx, |host, _| host.shown().unwrap().entity_id());
        assert_eq!(shown, top.entity_id());
        assert!(!focused_is(&mut f, &field));
        f.cx.simulate_keystrokes("escape");
        f.cx.run_until_parked();
        let shown = f.host.read_with(f.cx, |host, _| host.shown().unwrap().entity_id());
        assert_eq!(shown, dialog.entity_id(), "the dialog under it is back");
        assert!(focused_is(&mut f, &field), "with its focus where it was");
        assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.name_text()), "feature/x");
        f.cx.simulate_keystrokes("escape");
        f.cx.run_until_parked();
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_none()));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_touched_field_shows_its_error(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        let untouched =
            dialog.read_with(f.cx, |dialog, _| dialog.form().fields().all(|(_, field)| field.shown_error().is_none()));
        assert!(untouched, "an untouched field shows no error");
        f.cx.simulate_input("-bad");
        f.cx.run_until_parked();
        let error =
            dialog.read_with(f.cx, |dialog, _| dialog.form().fields().find_map(|(_, field)| field.shown_error()));
        assert!(error.is_some_and(|error| error.contains("cannot start with")));
        // The primary button stays disabled while the field is invalid.
        assert!(!dialog.read_with(f.cx, |dialog, cx| dialog.can_accept(cx)));
    }

    // ---------------------------------------------------------------------------------------------------------------
    // What a screen reader gets (the accessibility tree GPUI builds once one is connected).

    #[sgd_selfcheck_macros::view_test]
    fn a_screen_reader_meets_a_named_modal_dialog_and_lands_in_its_named_field(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        let title = dialog.read_with(f.cx, |dialog, _| dialog.dialog().title.to_string());
        let tree = A11yTree::of(f.cx);
        tree.expect(Role::Dialog, &title);
        tree.expect(Role::Heading, &title);
        let focused = tree.focused().expect("a focused node");
        assert!(focused.is(Role::TextInput), "focus is on the field:\n{}", tree.outline());
        assert_eq!(focused.name(), "Branch name");
        assert_eq!(focused.placeholder.as_deref(), Some("feature/name"));
        tree.expect(Role::Button, "Cancel");
        tree.expect(Role::Button, "Create branch");
        assert!(tree.unnamed_controls().is_empty(), "unnamed controls in\n{}", tree.outline());

        f.cx.simulate_input("feature/x");
        let tree = A11yTree::of(f.cx);
        assert_eq!(tree.expect(Role::TextInput, "Branch name").value.as_deref(), Some("feature/x"));
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_confirmation_reads_its_message_and_target_and_starts_on_cancel(cx: &mut TestAppContext) {
        let f = fixture(cx);
        let service = f.service.clone();
        let completion = f.cx.update(|_, cx| {
            service.update(cx, |service, cx| {
                service.confirm("Delete", "Delete the worktree?", Some("C:/demo/wt".into()), "Delete", true, cx)
            })
        });
        let _result = done(f.cx, completion);
        f.cx.run_until_parked();
        let tree = A11yTree::of(f.cx);
        let dialog = tree.expect(Role::Dialog, "Delete");
        let inside: Vec<String> = tree.descendants(dialog).iter().map(|node| node.name().to_string()).collect();
        assert!(inside.contains(&"Delete the worktree?".to_string()), "{inside:?}");
        assert!(inside.contains(&"C:/demo/wt".to_string()), "{inside:?}");
        let focused = tree.focused().unwrap();
        assert!(focused.is(Role::Button) && focused.name() == "Cancel", "{}", tree.outline());
    }

    #[sgd_selfcheck_macros::view_test]
    fn the_footer_error_is_text_in_the_dialog(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let dialog = new_branch(&mut f);
        f.cx.run_until_parked();
        f.cx.update(|_, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.dialog_mut().error = Some("The branch exists already.".into());
                cx.notify();
            })
        });
        f.cx.run_until_parked();
        let tree = A11yTree::of(f.cx);
        tree.expect(Role::Label, "The branch exists already.");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_dialog_with_a_secondary_button_has_three_tab_stops(cx: &mut TestAppContext) {
        let f = fixture(cx);
        let service = f.service.clone();
        f.cx.update(|_, cx| {
            let dialog = cx.new(|_| SwitchWithChangesDialog::new("main", "feature/x", 3));
            service.update(cx, |service, cx| service.show(dialog, cx));
        });
        f.cx.run_until_parked();
        let (cancel, secondary, primary) = f.host.read_with(f.cx, |host, _| {
            (host.cancel_button.clone(), host.secondary_button.clone(), host.primary_button.clone())
        });
        let start = f
            .cx
            .update(|window, _| [&cancel, &secondary, &primary].iter().position(|handle| handle.is_focused(window)));
        assert!(start.is_some(), "focus starts on one of the buttons");
        let mut seen = HashSet::new();
        for _ in 0..3 {
            let current = f.cx.update(|window, _| {
                [&cancel, &secondary, &primary].iter().position(|handle| handle.is_focused(window))
            });
            seen.insert(current.unwrap());
            f.cx.simulate_keystrokes("tab");
        }
        assert_eq!(seen.len(), 3);
    }
    // ------------------------------------------------------------------------------------ the sign-in dialogs

    fn show_signin<M: sgd_workspace::dialogs::DialogModel + 'static>(
        fixture: &mut Fixture,
        make: impl FnOnce() -> M,
    ) -> (Entity<M>, sgd_workspace::dialogs::Completion) {
        let dialog = fixture.cx.new(|_| make());
        let service = fixture.service.clone();
        let shown = dialog.clone();
        let completion = fixture.cx.update(move |_, cx| service.update(cx, |service, cx| service.show(shown, cx)));
        fixture.cx.run_until_parked();
        (dialog, completion)
    }

    fn github_credentials() -> sgd_workspace::signin::CredentialsDialog {
        sgd_workspace::signin::CredentialsDialog::new(
            sgd_workspace::signin::CredentialsPrompt {
                url: "https://github.com/example/orchard.git".into(),
                host: "github.com".into(),
                username: None,
                reason: sgd_workspace::signin::CredentialsReason::NothingStored,
                saved_refused: false,
                username_locked: false,
                large_files: None,
                header_kept_back: None,
                extras: Default::default(),
            },
            true,
            sgd_workspace::platform::OsInfo::current(),
        )
    }

    /// The token a test types: if any node of the accessibility tree mentions it, the field leaks.
    const TOKEN: &str = "ghp_not_a_real_token_0123456789";

    #[sgd_selfcheck_macros::view_test]
    fn the_sign_in_dialog_takes_the_secret_by_typing_and_no_text_of_it_reaches_the_tree(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let (dialog, completion) = show_signin(&mut f, github_credentials);
        let result = done(f.cx, completion);
        // Focus starts in the user name, then the secret field takes the token.
        f.cx.simulate_input("alex-example");
        f.cx.simulate_keystrokes("tab");
        f.cx.simulate_input(TOKEN);
        let tree = A11yTree::of(f.cx);
        let secret = tree.expect(Role::PasswordInput, "Password or token");
        assert!(secret.value.is_none(), "a screen reader gets no value of the secret field");
        for node in tree.nodes() {
            for text in
                [node.label.as_deref(), node.value.as_deref(), node.description.as_deref()].into_iter().flatten()
            {
                assert!(!text.contains(TOKEN) && !text.contains("ghp_"), "{text:?} shows the secret");
            }
        }
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(true));
        let (username, secret, _) = dialog.update(f.cx, |dialog, _| dialog.take_answer());
        assert_eq!((username.as_str(), secret.expose()), ("alex-example", TOKEN));
    }

    #[sgd_selfcheck_macros::view_test]
    fn the_sign_in_dialog_cannot_be_accepted_without_a_secret_and_escape_cancels(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let (dialog, completion) = show_signin(&mut f, github_credentials);
        let result = done(f.cx, completion);
        f.cx.simulate_input("alex-example");
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert!(f.host.read_with(f.cx, |host, _| host.shown().is_some()), "Enter with no secret does nothing");
        f.cx.simulate_keystrokes("escape");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(false));
        // Closing wipes what was typed: the dialog hands out nothing.
        let (_, secret, _) = dialog.update(f.cx, |dialog, _| dialog.take_answer());
        assert!(secret.is_empty());
    }

    /// Where the Git settings switch saved sign-ins off, the boxes are not there, for the keyboard neither, and the dialog
    /// says why.
    #[sgd_selfcheck_macros::view_test]
    fn a_sign_in_that_is_not_saved_has_no_box_on_the_way_of_the_tab_key(cx: &mut TestAppContext) {
        use sgd_workspace::signin::CredentialsPlace;
        let repository = || "https://github.com/example/orchard.git".to_string();
        let mut walks = Vec::new();
        for (place, boxes) in [
            (
                CredentialsPlace::Choice { repository: repository(), fixed: false, offered: true },
                vec!["Save in", "For this repository only"],
            ),
            (CredentialsPlace::NotSaved { repository: repository() }, Vec::new()),
        ] {
            let mut f = fixture(cx);
            let not_saved = matches!(place, CredentialsPlace::NotSaved { .. });
            let (_, _completion) = show_signin(&mut f, move || {
                let mut prompt = github_credentials().prompt().clone();
                prompt.extras.place = place;
                sgd_workspace::signin::CredentialsDialog::new(prompt, true, sgd_workspace::platform::OsInfo::current())
            });
            let tree = A11yTree::of(f.cx);
            let window = tree.expect(Role::Dialog, "Sign in to github.com");
            let inside = tree.descendants(window);
            let ticks: Vec<&str> =
                inside.iter().filter(|node| node.is(Role::CheckBox)).map(|node| node.name()).collect();
            assert_eq!(ticks.len(), boxes.len(), "{ticks:?}");
            assert!(ticks.iter().zip(&boxes).all(|(tick, wanted)| tick.starts_with(wanted)), "{ticks:?}");
            let said = "Your Git settings switch saved sign-ins off for this address (an empty credential.helper).";
            assert_eq!(inside.iter().any(|node| node.name().starts_with(said)), not_saved);
            // Once around with the Tab key.
            let mut walk = Vec::new();
            for _ in 0..12 {
                let name = A11yTree::of(f.cx).focused().map(|node| node.name().to_string()).unwrap_or_default();
                if walk.first() == Some(&name) {
                    break;
                }
                walk.push(name);
                f.cx.simulate_keystrokes("tab");
                f.cx.run_until_parked();
            }
            assert!(walk.len() < 12, "{walk:?}");
            for wanted in ["Save in", "For this repository only"] {
                assert_eq!(walk.iter().any(|name| name.starts_with(wanted)), !not_saved, "{wanted}: {walk:?}");
            }
            walks.push(walk.len());
        }
        assert_eq!(walks[0], walks[1] + 2, "only the two boxes are missing");
    }

    /// Whatever operation asks, a sign-in for large files says so above the fields, and that the repository chose the
    /// server where it did: the person must read it before a password is typed.
    #[sgd_selfcheck_macros::view_test]
    fn a_sign_in_for_large_files_says_who_asks_before_the_password_field(cx: &mut TestAppContext) {
        use sgd_workspace::signin::LargeFilesServer;
        for (which, said) in [
            (LargeFilesServer::Expected, "large files (Git LFS)"),
            (LargeFilesServer::OverHttpsForSsh, "your SSH key does not count"),
            (LargeFilesServer::NamedByRepository, "The repository's .lfsconfig asks for its large files at github.com"),
        ] {
            let mut f = fixture(cx);
            let (_, _completion) = show_signin(&mut f, move || {
                let mut prompt = github_credentials().prompt().clone();
                prompt.large_files = Some(which);
                prompt.header_kept_back = Some("The header was not sent there.".into());
                sgd_workspace::signin::CredentialsDialog::new(prompt, true, sgd_workspace::platform::OsInfo::current())
            });
            let tree = A11yTree::of(f.cx);
            let window = tree.expect(Role::Dialog, "Sign in to github.com");
            let inside: Vec<String> = tree.descendants(window).iter().map(|node| node.name().to_string()).collect();
            let at = |wanted: &str| inside.iter().position(|name| name.contains(wanted));
            let field = at("Password or token").unwrap_or_else(|| panic!("no password field in {inside:?}"));
            for note in [said, "The header was not sent there."] {
                assert!(at(note).is_some_and(|note| note < field), "{note:?} is not above the field: {inside:?}");
            }
        }
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_question_about_trust_starts_on_cancel_so_enter_trusts_nothing(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let (_, completion) = show_signin(&mut f, || {
            sgd_workspace::signin::UnknownHostDialog::new(sgd_workspace::signin::UnknownHostPrompt {
                host: "git.example.com".into(),
                port: 22,
                key_type: "ssh-ed25519".into(),
                fingerprint: "SHA256:abc".into(),
                known_key_types: Vec::new(),
                known_hosts_file: std::path::PathBuf::from("known_hosts"),
                alias: None,
                strict: false,
                token: sgd_workspace::signin::EngineToken::none(),
            })
        });
        let result = done(f.cx, completion);
        let cancel = f.host.read_with(f.cx, |host, _| host.cancel_button.clone());
        assert!(f.cx.update(|window, _| cancel.is_focused(window)), "Cancel has the initial focus");
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(false), "Enter on the initial focus does not trust the server");
    }

    fn ssh_question(password: Option<(&str, &str)>) -> sgd_workspace::signin::SshQuestionDialog {
        sgd_workspace::signin::SshQuestionDialog::new(sgd_workspace::signin::SshQuestionPrompt {
            host: "git.example.com".into(),
            port: 22,
            password: password.map(|(user, host)| (user.to_string(), host.to_string())),
            text: "Verification code:".into(),
            rejected: false,
            token: sgd_workspace::signin::EngineToken::none(),
        })
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_question_of_the_ssh_program_stands_apart_and_its_answer_is_hidden_until_asked(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let (dialog, completion) = show_signin(&mut f, || ssh_question(None));
        let result = done(f.cx, completion);
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(result.get(), None, "Enter with no answer does nothing");
        f.cx.simulate_input("246810");
        let tree = A11yTree::of(f.cx);
        let window = tree.expect(Role::Dialog, "Question from SSH");
        let inside: Vec<String> = tree.descendants(window).iter().map(|node| node.name().to_string()).collect();
        for text in [
            "Your SSH program asks:",
            "Verification code:",
            "This text comes from your SSH program or the server.",
            "The answer is used once and is not saved.",
        ] {
            assert!(inside.iter().any(|name| name == text), "{text} is missing in {inside:?}");
        }
        assert_eq!(tree.expect(Role::PasswordInput, "Answer").value, None);
        tree.expect(Role::Button, "Send answer");
        tree.expect(Role::CheckBox, "Show the answer");
        assert!(tree.unnamed_controls().is_empty(), "unnamed controls in\n{}", tree.outline());
        dialog.update(f.cx, |dialog, cx| {
            assert!(!dialog.is_shown());
            dialog.set_shown(true);
            cx.notify();
        });
        f.cx.run_until_parked();
        // Shown on the screen, still nothing for text services; typing goes on where it was.
        let json = f.cx.update(|window, _| window.debug_a11y_tree_json()).unwrap();
        assert!(!json.contains("246810"));
        f.cx.simulate_input("9");
        f.cx.simulate_keystrokes("enter");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(true));
        assert_eq!(dialog.update(f.cx, |dialog, _| dialog.take_secret()).expose(), "2468109");
    }

    #[sgd_selfcheck_macros::view_test]
    fn a_password_for_a_jump_server_names_both_servers_and_cannot_be_shown(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let (_, completion) = show_signin(&mut f, || ssh_question(Some(("ada", "jump.example.com"))));
        let result = done(f.cx, completion);
        let tree = A11yTree::of(f.cx);
        let window = tree.expect(Role::Dialog, "Sign in to jump.example.com");
        let inside: Vec<String> = tree.descendants(window).iter().map(|node| node.name().to_string()).collect();
        for text in [
            "Your SSH program asks for the password of ada@jump.example.com.",
            "The password is kept in memory until the app closes. It is never saved.",
        ] {
            assert!(inside.iter().any(|name| name == text), "{text} is missing in {inside:?}");
        }
        assert!(inside.iter().any(|name| name.contains("git.example.com")), "the target is missing in {inside:?}");
        assert!(!tree.outline().contains("Show the answer"));
        f.cx.simulate_input("secret");
        f.cx.simulate_keystrokes("escape");
        f.cx.run_until_parked();
        assert_eq!(result.get(), Some(false));
    }
}
