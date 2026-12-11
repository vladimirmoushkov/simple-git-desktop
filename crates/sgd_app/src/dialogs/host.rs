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

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, Context, Entity, EntityId, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, actions, div, px,
};
use sgd_workspace::dialogs::{AnyDialog, DialogDefault, DialogService, DialogServiceEvent};

use crate::controls::{Button, ButtonKind, scroll_thumb};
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

/// The body of one dialog: its view and where focus starts.
#[derive(Clone)]
pub struct DialogBody {
    pub view: AnyView,
    first_focus: Rc<dyn Fn(&App) -> Option<FocusHandle>>,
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
    bodies: HashMap<EntityId, (AnyDialog, DialogBody)>,
    return_focus: Option<FocusHandle>,
    covered_focus: HashMap<EntityId, Option<FocusHandle>>,
    surface: FocusHandle,
    cancel_button: FocusHandle,
    secondary_button: FocusHandle,
    primary_button: FocusHandle,
    scroll: ScrollHandle,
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
            (None, Some(_)) => self.return_focus = focused,
            (Some(previous), Some(next))
                if previous.entity_id() != next.entity_id() && !previous.state(cx).is_closed() =>
            {
                // A dialog opened over this one: remember where its focus was.
                self.covered_focus.insert(previous.entity_id(), focused);
            }
            _ => {}
        }
        self.shown = next.clone();
        self.bodies.retain(|_, (dialog, _)| !dialog.state(cx).is_closed());
        self.covered_focus.retain(|id, _| self.bodies.contains_key(id));
        match next {
            Some(dialog) => {
                if !self.bodies.contains_key(&dialog.entity_id())
                    && let Some(body) = super::bodies::build_body(&dialog, window, cx)
                {
                    self.bodies.insert(dialog.entity_id(), (dialog.clone(), body));
                }
                match self.covered_focus.remove(&dialog.entity_id()).flatten() {
                    Some(handle) => window.focus(&handle, cx),
                    None => self.focus_initial(&dialog, window, cx),
                }
            }
            None => {
                if let Some(handle) = self.return_focus.take() {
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
            window.focus(&self.cancel_button, cx);
            return;
        }
        let field = self.bodies.get(&dialog.entity_id()).and_then(|(_, body)| (body.first_focus)(cx));
        if let Some(handle) = field {
            window.focus(&handle, cx);
        } else if dialog.can_accept(cx) {
            window.focus(&self.primary_button, cx);
        } else if has_cancel {
            window.focus(&self.cancel_button, cx);
        } else {
            window.focus(&self.primary_button, cx);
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
            .children(text.map(|(text, is_error)| {
                div().text_color(if is_error { palette.danger } else { palette.text_muted }).child(text)
            }))
            .into_any_element()
    }
}

impl Render for DialogHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(dialog) = self.shown.clone() else { return div().into_any_element() };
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
            .role(Role::Dialog)
            .aria_label(title.clone())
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
                    .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .children(subtitle.map(|text| div().text_size(px(12.)).text_color(palette.text_muted).child(text))),
            )
            // The gap under the header stays put; a hairline appears once the body has scrolled under it.
            .child(div().flex_none().h(px(1.)).w_full().bg(if scrolled { palette.line } else { gpui::transparent_black() }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .max_h(px(520.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("dialog-body")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(div().mx(px(20.)).mt(px(2.)).mb(px(14.)).children(body)),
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
                    .border_t_1()
                    .border_color(palette.line)
                    .child(status)
                    .child(div().flex().flex_row().gap(px(8.)).flex_none().children(cancel).children(secondary).child(primary)),
            );

        // The scrim; clicks on it do nothing.
        div()
            .id("dialog-scrim")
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
