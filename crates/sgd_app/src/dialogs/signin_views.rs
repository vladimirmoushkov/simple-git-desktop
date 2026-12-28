//! The bodies of the sign-in dialogs (`sgd_workspace::signin`): an unknown SSH server, a changed or revoked server key,
//! a key's passphrase, a user name and password or token, the Windows account and an untrusted certificate. They only
//! show what the model holds; the host draws the title, the status line and the buttons, and gives Cancel the first
//! focus where the model asks for it (`initial_focus_cancel`).
//!
//! Deviation: GPUI has no selectable text, so a fingerprint sits in a monospace box with a Copy button instead of a
//! selectable line.
//!
//! Secrets: the password and passphrase fields are secret `TextInput`s (bullets, nothing for text services, Copy and Cut
//! disabled, no value in the accessibility tree). Each change hands the model a `Secret`; when the dialog closes the
//! field is cleared. No secret is a `String` on the way.

use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::dialogs::{DialogActions, DialogModel as _};
use sgd_workspace::signin::{
    CertificateDialog, CredentialsDialog, GITHUB_TOKEN_PAGE, HostKeyChangedDialog, PassphraseDialog,
    RedirectRefusedDialog, SshQuestionDialog, UnknownHostDialog, WindowsAccountDialog,
};

use super::standard_views::target_box;
use crate::controls::a11y;
use crate::controls::{Button, ButtonKind, CheckBox, hint_line, icon_button, target_label, text_field};
use crate::kit::ic;
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};

fn paragraph(id: &'static str, text: impl Into<SharedString>, palette: &Palette) -> AnyElement {
    div().text_size(px(13.)).text_color(palette.text).child(a11y::text(id, text)).into_any_element()
}

fn muted(id: &'static str, text: impl Into<SharedString>, palette: &Palette) -> AnyElement {
    div().text_size(px(12.)).text_color(palette.text_muted).child(a11y::text(id, text)).into_any_element()
}

/// The focus of a dialog's Copy buttons, in the order in which they stand: at most the four saved keys and the new one.
pub type CopyStops = [FocusHandle; 5];

/// A fingerprint in the code font with a Copy button.
fn fingerprint_row(
    id: &'static str,
    label: Option<SharedString>,
    fingerprint: &str,
    focus: &FocusHandle,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let palette = *Palette::get(cx);
    let text = fingerprint.to_string();
    let copy = text.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(label.map(|label| muted(id, label, &palette)))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(div().flex_1().min_w(px(0.)).child(target_box(text, &palette)))
                .child(icon_button(
                    (id, 1usize),
                    ic::COPY,
                    "Copy the fingerprint",
                    true,
                    true,
                    Some(focus),
                    move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())),
                    window,
                    cx,
                )),
        )
        .into_any_element()
}

/// "Unknown SSH server".
pub fn unknown_host(dialog: &UnknownHostDialog, copy_stops: &CopyStops, window: &Window, cx: &App) -> AnyElement {
    let palette = *Palette::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(paragraph("headline", dialog.headline(), &palette))
        .child(fingerprint_row("fingerprint", None, dialog.fingerprint(), &copy_stops[0], window, cx))
        .children(dialog.alias_note().map(|note| muted("alias", note, &palette)))
        .child(paragraph("advice", dialog.advice(), &palette))
        .into_any_element()
}

/// "Server moved": the address in use, where the server sent the app, what was and was not sent, and what to change.
pub fn redirect_refused(
    dialog: &RedirectRefusedDialog,
    copy_stops: &CopyStops,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let palette = *Palette::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(paragraph("headline", dialog.headline(), &palette))
        .child(fingerprint_row("from", Some(dialog.from_label().into()), dialog.from(), &copy_stops[0], window, cx))
        .child(fingerprint_row("to", Some(dialog.to_label().into()), dialog.to(), &copy_stops[1], window, cx))
        .child(paragraph("consequence", dialog.consequence(), &palette))
        .child(muted("what", dialog.what_to_change(), &palette))
        .into_any_element()
}

/// "Server key changed" and "Server key revoked".
pub fn host_key_changed(
    dialog: &HostKeyChangedDialog,
    copy_stops: &CopyStops,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let palette = *Palette::get(cx);
    let saved = dialog.saved().to_vec();
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(paragraph("headline", dialog.headline(), &palette))
        .children(saved.iter().enumerate().map(|(index, fingerprint)| {
            let label = if saved.len() == 1 {
                "Saved in known_hosts".to_string()
            } else {
                format!("Saved in known_hosts ({})", index + 1)
            };
            let id: &'static str = ["saved-1", "saved-2", "saved-3", "saved-4"][index.min(3)];
            fingerprint_row(id, Some(label.into()), fingerprint, &copy_stops[index.min(3)], window, cx)
        }))
        .child(fingerprint_row("now", Some(dialog.now_label().into()), dialog.now(), &copy_stops[4], window, cx))
        .child(paragraph("consequence", dialog.consequence(), &palette))
        .child(muted("how", dialog.how_to_continue(), &palette))
        .into_any_element()
}

/// "Sign in to {host} with your Windows account?"
pub fn windows_account(dialog: &WindowsAccountDialog, cx: &App) -> AnyElement {
    let palette = *Palette::get(cx);
    paragraph("message", dialog.message(), &palette)
}

/// "Untrusted certificate".
pub fn certificate(dialog: &CertificateDialog, copy_stops: &CopyStops, window: &Window, cx: &App) -> AnyElement {
    let palette = *Palette::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(paragraph("headline", dialog.headline(), &palette))
        .child(fingerprint_row("fingerprint", None, dialog.fingerprint(), &copy_stops[0], window, cx))
        .children(dialog.replaces_note().map(|note| {
            div().text_size(px(13.)).text_color(palette.danger).child(a11y::text("replaces", note)).into_any_element()
        }))
        .child(paragraph("advice", dialog.advice(), &palette))
        .into_any_element()
}

fn secret_input(placeholder: &'static str, label: &'static str, cx: &mut App) -> Entity<TextInput> {
    cx.new(|cx| TextInput::new(placeholder, cx).label(label).secret().tab_stop(true))
}

/// The passphrase of a key.
pub struct PassphraseView {
    dialog: Entity<PassphraseDialog>,
    input: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl PassphraseView {
    pub fn new(dialog: Entity<PassphraseDialog>, cx: &mut Context<Self>) -> Self {
        let input = secret_input("Passphrase", "Passphrase", cx);
        let subscriptions = vec![
            cx.subscribe(&input, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let secret = input.read(cx).take_secret();
                    this.dialog.update(cx, |dialog, cx| {
                        dialog.set_secret(secret);
                        cx.notify();
                    });
                }
                TextInputEvent::Confirm => this.dialog.activate_default(cx),
                TextInputEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
            }),
            cx.observe(&dialog, |this, dialog, cx| {
                if dialog.read(cx).dialog().is_closed() {
                    this.input.update(cx, |input, cx| input.clear_secret(cx));
                }
                cx.notify();
            }),
        ];
        Self { dialog, input, _subscriptions: subscriptions }
    }

    pub fn first_focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.read(cx).focus_handle_ref().clone())
    }
}

impl Render for PassphraseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (key, problem, note) = {
            let dialog = self.dialog.read(cx);
            (dialog.key_path(), dialog.problem(), dialog.memory_note())
        };
        let focus = self.input.read(cx).focus_handle(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(paragraph("headline", "This private key is protected by a passphrase.", &palette))
            .child(target_box(key, &palette))
            .child(
                div()
                    .child(target_label("_Passphrase", focus, true))
                    .child(text_field(&self.input, false, window, cx))
                    .children(problem.map(|text| hint_line(text, true, false, &palette))),
            )
            .child(muted("memory", note, &palette))
    }
}

/// A question of the person's own ssh program. Its words stand in a box of their own, never as the app's.
pub struct SshQuestionView {
    dialog: Entity<SshQuestionDialog>,
    input: Entity<TextInput>,
    show: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl SshQuestionView {
    pub fn new(dialog: Entity<SshQuestionDialog>, cx: &mut Context<Self>) -> Self {
        let label = dialog.read(cx).answer_label();
        let input = secret_input(label, label, cx);
        let subscriptions = vec![
            cx.subscribe(&input, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let secret = input.read(cx).take_secret();
                    this.dialog.update(cx, |dialog, cx| {
                        dialog.set_secret(secret);
                        cx.notify();
                    });
                }
                TextInputEvent::Confirm => this.dialog.activate_default(cx),
                TextInputEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
            }),
            cx.observe(&dialog, |this, dialog, cx| {
                let (closed, shown) = (dialog.read(cx).dialog().is_closed(), dialog.read(cx).is_shown());
                this.input.update(cx, |input, cx| {
                    input.set_revealed(shown, cx);
                    if closed {
                        input.clear_secret(cx);
                    }
                });
                cx.notify();
            }),
        ];
        Self { dialog, input, show: cx.focus_handle().tab_stop(true), _subscriptions: subscriptions }
    }

    pub fn first_focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.read(cx).focus_handle_ref().clone())
    }
}

impl Render for SshQuestionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let dialog = self.dialog.read(cx);
        let (headline, quoted, origin, label) =
            (dialog.headline(), dialog.quoted(), dialog.origin_note(), dialog.answer_label());
        let (problem, note) = (dialog.problem(), dialog.memory_note());
        let shown = dialog.can_show().then(|| dialog.is_shown());
        let focus = self.input.read(cx).focus_handle(cx);
        let toggle = self.dialog.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(paragraph("headline", headline, &palette))
            .children(quoted.map(|text| target_box(text, &palette)))
            .children(origin.map(|text| muted("origin", text, &palette)))
            .child(
                div()
                    .child(target_label(if label == "Answer" { "_Answer" } else { "_Password" }, focus, true))
                    .child(text_field(&self.input, false, window, cx))
                    .children(problem.map(|text| hint_line(text, true, false, &palette))),
            )
            .children(shown.map(|shown| {
                CheckBox::new("ssh-show-answer", "Show the answer", shown).focus(&self.show).on_toggle(
                    move |checked, _, cx| {
                        toggle.update(cx, |dialog, cx| {
                            dialog.set_shown(checked);
                            cx.notify();
                        });
                    },
                )
            }))
            .child(muted("memory", note, &palette))
    }
}

/// A user name and a password or token.
pub struct CredentialsView {
    dialog: Entity<CredentialsDialog>,
    user: Entity<TextInput>,
    secret: Entity<TextInput>,
    save: FocusHandle,
    only_here: FocusHandle,
    link: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl CredentialsView {
    pub fn new(dialog: Entity<CredentialsDialog>, cx: &mut Context<Self>) -> Self {
        let user = cx.new(|cx| TextInput::new("User name", cx).label("User name").tab_stop(true));
        let (name, locked) = {
            let model = dialog.read(cx);
            (model.username().to_string(), model.username_locked())
        };
        user.update(cx, |input, cx| {
            input.sync_text(&name, cx);
            // The address names the user: no other name can sign in, so the field only shows it.
            input.set_disabled(locked, cx);
        });
        let secret = secret_input("Password or token", "Password or token", cx);
        let subscriptions = vec![
            cx.subscribe(&user, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.dialog.update(cx, |dialog, cx| {
                        dialog.set_username(&text);
                        cx.notify();
                    });
                }
                TextInputEvent::Confirm => this.dialog.activate_default(cx),
                TextInputEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
            }),
            cx.subscribe(&secret, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let secret = input.read(cx).take_secret();
                    this.dialog.update(cx, |dialog, cx| {
                        dialog.set_secret(secret);
                        cx.notify();
                    });
                }
                TextInputEvent::Confirm => this.dialog.activate_default(cx),
                TextInputEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
            }),
            cx.observe(&dialog, |this, dialog, cx| {
                if dialog.read(cx).dialog().is_closed() {
                    this.secret.update(cx, |input, cx| input.clear_secret(cx));
                }
                cx.notify();
            }),
        ];
        Self {
            dialog,
            user,
            secret,
            save: cx.focus_handle().tab_stop(true),
            only_here: cx.focus_handle().tab_stop(true),
            link: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    /// The user name when it is empty, else the password: the person types what is missing.
    pub fn first_focus(&self, cx: &App) -> Option<FocusHandle> {
        let user_empty = self.user.read(cx).is_empty();
        let input = if user_empty { &self.user } else { &self.secret };
        Some(input.read(cx).focus_handle_ref().clone())
    }
}

impl Render for CredentialsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (notes, account_note, only_here) = {
            let dialog = self.dialog.read(cx);
            let only_here = dialog
                .offers_only_here()
                .then(|| (dialog.only_here(), dialog.only_here_fixed(), dialog.only_here_hint()));
            (dialog.notes(), dialog.account_note(), only_here)
        };
        let keep_here = self.dialog.clone();
        let (message, refusal, github_note, can_save, save, save_label, warning, header_note) = {
            let dialog = self.dialog.read(cx);
            (
                dialog.message(),
                dialog.is_refusal(),
                dialog.github_note(),
                dialog.can_save(),
                dialog.save(),
                dialog.save_label(),
                dialog.unencrypted_warning(),
                dialog.header_note().map(str::to_string),
            )
        };
        let (user_focus, secret_focus) = (self.user.read(cx).focus_handle(cx), self.secret.read(cx).focus_handle(cx));
        let toggle = self.dialog.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(if refusal { palette.danger } else { palette.text })
                    .child(a11y::text("message", message)),
            )
            .children(notes.into_iter().zip(["note1", "note2"]).map(|(note, id)| muted(id, note, &palette)))
            .children(header_note.map(|note| muted("header", note, &palette)))
            .children(warning.map(|text| {
                div()
                    .text_size(px(12.))
                    .text_color(palette.danger)
                    .child(a11y::text("unencrypted", text))
                    .into_any_element()
            }))
            .children(github_note.map(|note| {
                div().flex().flex_col().items_start().gap(px(4.)).child(muted("github", note, &palette)).child(
                    Button::new("signin-token-page", "Open GitHub's token page")
                        .kind(ButtonKind::Secondary)
                        .compact()
                        .focus(&self.link)
                        .tooltip("Opens the personal access tokens page of GitHub in your browser")
                        .on_press(|_, cx| cx.open_url(GITHUB_TOKEN_PAGE)),
                )
            }))
            .child(
                div()
                    .child(target_label("_User name", user_focus, true))
                    .child(text_field(&self.user, false, window, cx)),
            )
            .child(div().child(target_label("Pass_word or token", secret_focus, true)).child(text_field(
                &self.secret,
                false,
                window,
                cx,
            )))
            .children(account_note.map(|note| muted("account", note, &palette)))
            .children((!can_save).then(|| muted("nosave", "Your sign-in is kept until the app closes.", &palette)))
            .children(can_save.then(|| {
                CheckBox::new("signin-save", save_label, save)
                    .focus(&self.save)
                    .on_toggle(move |checked, _, cx| {
                        toggle.update(cx, |dialog, cx| {
                            dialog.set_save(checked);
                            cx.notify();
                        });
                    })
                    .into_any_element()
            }))
            .children(only_here.map(|(checked, fixed, hint)| {
                let box_ = CheckBox::new("signin-only-here", "For this repository only", checked)
                    .focus(&self.only_here)
                    .enabled(!fixed)
                    .on_toggle(move |checked, _, cx| {
                        keep_here.update(cx, |dialog, cx| {
                            dialog.set_only_here(checked);
                            cx.notify();
                        });
                    });
                div().flex().flex_col().gap(px(4.)).pl(px(22.)).child(box_).child(muted(
                    "only-here-hint",
                    hint,
                    &palette,
                ))
            }))
    }
}
