//! The authentication fields of one remote: the mode, the private key file and what was found for the mode. Port of `Views/Dialogs/AuthenticationFieldsView.axaml`. Reusable: Repository settings places it
//! with the entity of its fields. (The clone dialog's authentication fields are ordinary form fields here.)
//!
//! Accessibility (C#'s names): a group "Authentication" holding the mode drop-down, "Private key file" and its browse
//! button; what was detected is announced (a polite live region).

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::settings::{AuthenticationFields, AuthenticationFieldsChanged};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::{
    DropItem, Dropdown, DropdownEvent, detection_panel, hint_line, icon_button, target_label, text_field,
};
use crate::kit::ic;
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};

/// What the owning dialog does with Enter and Esc in one of the boxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthenticationViewEvent {
    Confirm,
    Cancel,
}

pub struct AuthenticationView {
    fields: Entity<AuthenticationFields>,
    mode: Entity<Dropdown>,
    key: Entity<TextInput>,
    browse_key: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AuthenticationViewEvent> for AuthenticationView {}

impl AuthenticationView {
    pub fn new(fields: Entity<AuthenticationFields>, cx: &mut Context<Self>) -> Self {
        let mode = cx.new(|cx| Dropdown::new("auth-mode", "Authentication", cx));
        let key = cx.new(|cx| TextInput::new("~/.ssh/id_ed25519", cx).tab_stop(true).label("Private key file"));
        let subscriptions = vec![
            cx.observe(&fields, |_, _, cx| cx.notify()),
            cx.subscribe(&fields, |_, _, _: &AuthenticationFieldsChanged, cx| cx.notify()),
            cx.subscribe(&mode, |this, _, event: &DropdownEvent, cx| {
                let DropdownEvent::Selected(key) = event;
                this.fields.update(cx, |fields, cx| {
                    if let Some(mode) = fields.modes().iter().find(|mode| mode.name == key.as_ref()).copied() {
                        fields.set_mode(mode, cx);
                    }
                });
            }),
            cx.subscribe(&key, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.fields.update(cx, |fields, cx| fields.set_key_path(text, cx));
                }
                TextInputEvent::Confirm => cx.emit(AuthenticationViewEvent::Confirm),
                TextInputEvent::Cancel => cx.emit(AuthenticationViewEvent::Cancel),
            }),
        ];
        Self { fields, mode, key, browse_key: cx.focus_handle().tab_stop(true), _subscriptions: subscriptions }
    }

    /// The mode drop-down: the first thing a keyboard user reaches in these fields.
    pub fn first_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.mode.read(cx).focus_handle(cx)
    }
}

impl Render for AuthenticationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let fields = self.fields.read(cx);
        let items: Vec<DropItem> = fields.modes().iter().map(|mode| DropItem::new(mode.name, mode.name)).collect();
        let mode_key = SharedString::from(fields.mode().name);
        let enabled = fields.is_enabled();
        let key_text = fields.key_path().to_string();
        let show_key = fields.show_key();
        let description = fields.mode_description();
        let key_error = fields.key_error();
        let detection = fields
            .has_detection()
            .then(|| (fields.detection_ok(), fields.detection_text().unwrap_or_default().to_string()));
        self.mode.update(cx, |dropdown, cx| dropdown.sync(&items, Some(&mode_key), enabled, cx));
        for (input, text) in [(&self.key, &key_text)] {
            input.update(cx, |input, cx| {
                input.sync_text(text, cx);
                if input.is_disabled() == enabled {
                    input.set_disabled(!enabled, cx);
                }
            });
        }
        let view = cx.entity().downgrade();
        let path_row = |label: &'static str,
                        input: &Entity<TextInput>,
                        id: &'static str,
                        tooltip: &'static str,
                        focus: &FocusHandle,
                        error: Option<String>,
                        note: Option<&'static str>,
                        browse: fn(&mut AuthenticationFields, &mut Context<AuthenticationFields>),
                        window: &Window,
                        cx: &gpui::App| {
            let view = view.clone();
            div()
                .child(target_label(&format!("_{label}"), input.read(cx).focus_handle(cx), enabled))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(div().flex_1().min_w(px(0.)).child(text_field(input, true, window, cx)))
                        .child(icon_button(
                            id,
                            ic::FOLDER_OPEN,
                            tooltip,
                            false,
                            enabled,
                            Some(focus),
                            move |_, cx| {
                                view.update(cx, |this, cx| this.fields.update(cx, browse)).ok();
                            },
                            window,
                            cx,
                        )),
                )
                .children(error.filter(|error| !error.is_empty()).map(|error| hint_line(error, true, false, &palette)))
                .children(note.map(|note| hint_line(note, false, false, &palette)))
        };
        div()
            .id("authentication")
            .a11y(A11y::group("Authentication"))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .child(target_label("Au_thentication", self.mode.read(cx).focus_handle(cx), enabled))
                    .child(self.mode.clone())
                    .child(hint_line(description, false, false, &palette)),
            )
            .children(show_key.then(|| {
                path_row(
                    "Private key file",
                    &self.key,
                    "browse-key",
                    "Choose the private key file",
                    &self.browse_key,
                    key_error,
                    Some(
                        "You are asked for the passphrase when the key has one. It is kept in memory until the app closes and is never saved.",
                    ),
                    AuthenticationFields::browse_key,
                    window,
                    cx,
                )
            }))
            .children(detection.map(|(ok, text)| detection_panel(ok, text, &palette)))
    }
}
