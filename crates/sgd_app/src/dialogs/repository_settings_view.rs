//! The body of the Repository settings dialog: alias, commit identity, "Speed up Git" (under the built-in engine
//! "Refresh from file changes", with a line and Turn off for Git's own speed-ups left on) and the remote (its choice,
//! name, URL, authentication, HTTPS account and the connection check). Port of
//! `Views/Dialogs/RepositorySettingsDialogView.axaml(.cs)`; the account list loads when its list opens.

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::dialogs::DialogActions as _;
use sgd_workspace::settings::{REFRESH_HINT, REFRESH_LABEL, RepositorySettingsDialog};

use super::authentication_view::{AuthenticationView, AuthenticationViewEvent};
use crate::controls::{
    Button, CheckBox, ComboText, ComboTextEvent, DropItem, Dropdown, DropdownEvent, group_heading, hint_line,
    icon_button, status_strip, target_label, text_field,
};
use crate::kit::ic;
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};

pub struct RepositorySettingsView {
    dialog: Entity<RepositorySettingsDialog>,
    alias: Entity<TextInput>,
    identity: Entity<Dropdown>,
    remote: Entity<Dropdown>,
    remote_name: Entity<TextInput>,
    url: Entity<TextInput>,
    authentication: Entity<AuthenticationView>,
    account: Entity<ComboText>,
    edit_identities: FocusHandle,
    speed_up: FocusHandle,
    refresh: FocusHandle,
    turn_off: FocusHandle,
    cancel_work: FocusHandle,
    check: FocusHandle,
    accounts: FocusHandle,
    website: FocusHandle,
    own_sign_in: FocusHandle,
    forget_sign_in: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl RepositorySettingsView {
    pub fn new(dialog: Entity<RepositorySettingsDialog>, cx: &mut Context<Self>) -> Self {
        let (placeholder, fields) = {
            let dialog = dialog.read(cx);
            (dialog.alias_placeholder(), dialog.authentication().clone())
        };
        let alias = cx.new(|cx| TextInput::new(placeholder, cx).tab_stop(true).label("Alias"));
        let identity = cx.new(|cx| Dropdown::new("repo-identity", "Commit identity", cx));
        let remote = cx.new(|cx| Dropdown::new("repo-remote", "Remote", cx));
        let remote_name = cx.new(|cx| TextInput::new("origin", cx).tab_stop(true).label("Remote name"));
        let url = cx.new(|cx| {
            TextInput::new("https://github.com/owner/repository.git or git@host:owner/repository.git", cx)
                .tab_stop(true)
                .label("Repository URL")
        });
        let authentication = cx.new(|cx| AuthenticationView::new(fields, cx));
        let account = cx.new(|cx| {
            ComboText::new("repo-account", "HTTPS account", "Optional: the account to sign in with", false, cx)
        });

        let mut subscriptions = vec![cx.observe(&dialog, |_, _, cx| cx.notify())];
        let text =
            |input: &Entity<TextInput>,
             cx: &mut Context<Self>,
             set: fn(&mut RepositorySettingsDialog, &str, &mut Context<RepositorySettingsDialog>)| {
                cx.subscribe(input, move |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed => {
                        let text = input.read(cx).text().to_string();
                        this.dialog.update(cx, |dialog, cx| set(dialog, &text, cx));
                    }
                    TextInputEvent::Confirm => this.dialog.activate_default(cx),
                    TextInputEvent::Cancel => this.dialog.cancel(cx),
                })
            };
        subscriptions.push(text(&alias, cx, RepositorySettingsDialog::set_alias));
        subscriptions.push(text(&remote_name, cx, RepositorySettingsDialog::set_new_remote_name));
        subscriptions.push(text(&url, cx, RepositorySettingsDialog::set_url));
        subscriptions.push(cx.subscribe(&authentication, |this, _, event: &AuthenticationViewEvent, cx| match event {
            AuthenticationViewEvent::Confirm => this.dialog.activate_default(cx),
            AuthenticationViewEvent::Cancel => this.dialog.cancel(cx),
        }));
        subscriptions.push(cx.subscribe(&account, |this, _, event: &ComboTextEvent, cx| match event {
            ComboTextEvent::Changed(text) => this.dialog.update(cx, |dialog, cx| dialog.set_account(text, cx)),
            ComboTextEvent::Confirm => this.dialog.activate_default(cx),
            ComboTextEvent::Cancel => this.dialog.cancel(cx),
            ComboTextEvent::Opened => this.dialog.update(cx, |dialog, cx| dialog.load_accounts(cx)),
        }));
        subscriptions.push(cx.subscribe(&identity, |this, _, event: &DropdownEvent, cx| {
            let DropdownEvent::Selected(key) = event;
            let Ok(index) = key.parse::<usize>() else { return };
            this.dialog.update(cx, |dialog, cx| {
                if let Some(choice) = dialog.identity_choices().get(index).cloned() {
                    dialog.set_identity(choice, cx);
                }
            });
        }));
        subscriptions.push(cx.subscribe(&remote, |this, _, event: &DropdownEvent, cx| {
            let DropdownEvent::Selected(key) = event;
            let Ok(index) = key.parse::<usize>() else { return };
            this.dialog.update(cx, |dialog, cx| dialog.select_remote(index, cx));
        }));
        Self {
            dialog,
            alias,
            identity,
            remote,
            remote_name,
            url,
            authentication,
            account,
            edit_identities: cx.focus_handle().tab_stop(true),
            speed_up: cx.focus_handle().tab_stop(true),
            refresh: cx.focus_handle().tab_stop(true),
            turn_off: cx.focus_handle().tab_stop(true),
            cancel_work: cx.focus_handle().tab_stop(true),
            check: cx.focus_handle().tab_stop(true),
            accounts: cx.focus_handle().tab_stop(true),
            website: cx.focus_handle().tab_stop(true),
            own_sign_in: cx.focus_handle().tab_stop(true),
            forget_sign_in: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    /// The alias box (the dialog opens on it).
    pub fn first_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        Some(self.alias.read(cx).focus_handle_ref().clone())
    }
}

fn sync_input(input: &Entity<TextInput>, text: &str, enabled: bool, cx: &mut gpui::App) {
    input.update(cx, |input, cx| {
        input.sync_text(text, cx);
        if input.is_disabled() == enabled {
            input.set_disabled(!enabled, cx);
        }
    });
}

impl Render for RepositorySettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let dialog = self.dialog.read(cx);
        let alias = dialog.alias().to_string();
        let choices = dialog.identity_choices().to_vec();
        let chosen = choices.iter().position(|choice| choice == dialog.identity());
        let identity_detail = dialog.identity().detail.clone().filter(|detail| !detail.is_empty());
        let remotes: Vec<DropItem> = dialog
            .remotes()
            .iter()
            .enumerate()
            .map(|(index, remote)| {
                DropItem::new(index.to_string(), remote.caption().to_string()).icon(remote.is_new.then_some(ic::PLUS))
            })
            .collect();
        let remote_key = dialog
            .selected_remote()
            .and_then(|selected| dialog.remotes().iter().position(|remote| remote == selected))
            .map(|index| SharedString::from(index.to_string()));
        let (is_new_remote, new_name, name_error) =
            (dialog.is_new_remote(), dialog.new_remote_name().to_string(), dialog.remote_name_error());
        let (url, can_edit, can_check) = (dialog.url().to_string(), dialog.can_edit_remote(), dialog.can_check());
        let url_hides = dialog.url_hides_a_sign_in();
        let (is_working, status, status_error, has_status, can_cancel) = (
            dialog.is_working(),
            dialog.status().unwrap_or_default().to_string(),
            dialog.status_is_error(),
            dialog.has_status(),
            dialog.can_cancel_work(),
        );
        let (remote_error, remotes_note) = (dialog.remote_error(cx), dialog.remotes_note());
        let (show_account, show_github) = (dialog.show_account(cx), dialog.show_github_accounts(cx));
        let (account, account_choices, loading_accounts) =
            (dialog.account().to_string(), dialog.account_choices().to_vec(), dialog.is_loading_accounts());
        let (speed_label, speed_on, speed_enabled, speed_hint) =
            (dialog.speed_up_label(), dialog.speed_up(), dialog.can_change_speed_up(), dialog.speed_up_hint());
        let (refresh_offered, refresh_on, refresh_enabled) =
            (dialog.refresh_offered(), dialog.refresh_from_changes(), dialog.can_change_refresh());
        let (git_line, can_turn_off) = (dialog.git_speed_ups_line(), dialog.can_turn_off_git_speed_ups());

        sync_input(&self.alias, &alias, true, cx);
        sync_input(&self.remote_name, &new_name, can_edit, cx);
        sync_input(&self.url, &url, can_edit, cx);
        let items: Vec<DropItem> = choices
            .iter()
            .enumerate()
            .map(|(index, choice)| DropItem::new(index.to_string(), choice.caption.clone()))
            .collect();
        let chosen_key = chosen.map(|index| SharedString::from(index.to_string()));
        self.identity.update(cx, |dropdown, cx| dropdown.sync(&items, chosen_key.as_ref(), true, cx));
        self.remote.update(cx, |dropdown, cx| dropdown.sync(&remotes, remote_key.as_ref(), !is_working, cx));
        self.account.update(cx, |combo, cx| combo.sync(&account, &account_choices, can_edit, cx));

        let dialog_entity = self.dialog.clone();
        let identity_box = div()
            .child(target_label("Commit _identity", self.identity.read(cx).focus_handle(cx), true))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w(px(0.)).child(self.identity.clone()))
                    .child(
                        Button::marked("repo-edit-identities", "E_dit identities…")
                            .focus(&self.edit_identities)
                            .tooltip("Add, edit or remove commit identity profiles")
                            .on_press(move |_, cx| {
                                RepositorySettingsDialog::edit_identities(&dialog_entity, cx).detach();
                            }),
                    ),
            )
            .children(identity_detail.map(|detail| hint_line(detail, false, false, &palette)));

        let speed_dialog = self.dialog.clone();
        let speed_offered = self.dialog.read(cx).speed_up_offered();
        let speed_box = speed_offered.then(|| {
            div()
                .child(
                    CheckBox::new("speed-up", speed_label, speed_on)
                        .help(speed_hint.clone())
                        .enabled(speed_enabled)
                        .focus(&self.speed_up)
                        .on_toggle(move |on, _, cx| speed_dialog.update(cx, |dialog, cx| dialog.set_speed_up(on, cx))),
                )
                .child(hint_line(speed_hint, false, true, &palette))
        });
        let refresh_dialog = self.dialog.clone();
        let turn_off_dialog = self.dialog.clone();
        let refresh_box = refresh_offered.then(|| {
            div()
                .child(
                    CheckBox::new("refresh-from-changes", REFRESH_LABEL, refresh_on)
                        .help(REFRESH_HINT)
                        .enabled(refresh_enabled)
                        .focus(&self.refresh)
                        .on_toggle(move |on, _, cx| {
                            refresh_dialog.update(cx, |dialog, cx| dialog.set_refresh_from_changes(on, cx))
                        }),
                )
                .child(hint_line(REFRESH_HINT, false, true, &palette))
                .children(git_line.map(|line| {
                    div()
                        .mt(px(8.))
                        .ml(px(28.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w(px(0.)).child(hint_line(line, false, false, &palette).mt(px(0.))))
                        .child(
                            Button::new("repo-turn-off-git-speed-ups", "Turn off")
                                .compact()
                                .enabled(can_turn_off)
                                .focus(&self.turn_off)
                                .tooltip("Remove Git's file monitor and untracked-files cache from this repository's Git settings")
                                .on_press(move |_, cx| {
                                    turn_off_dialog.update(cx, |dialog, cx| dialog.turn_off_git_speed_ups(cx))
                                }),
                        )
                }))
        });

        let cancel_dialog = self.dialog.clone();
        let cancel = can_cancel.then(|| {
            Button::new("repo-cancel-work", "Cancel")
                .compact()
                .focus(&self.cancel_work)
                .tooltip("Stop reading or checking the remote")
                .on_press(move |_, cx| cancel_dialog.update(cx, |dialog, cx| dialog.cancel_work(cx)))
                .into_any_element()
        });
        let remote_head = div().flex().flex_col().gap(px(6.)).child(group_heading("Remote", &palette)).children(
            has_status.then(|| status_strip("repo-spinner", is_working, status, status_error, cancel, &palette)),
        );

        let remote_row = div()
            .flex()
            .flex_row()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(target_label("_Remote", self.remote.read(cx).focus_handle(cx), !is_working))
                    .child(self.remote.clone())
                    .children(remotes_note.map(|note| hint_line(note, false, false, &palette))),
            )
            .children(is_new_remote.then(|| {
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(target_label("Remote _name", self.remote_name.read(cx).focus_handle(cx), can_edit))
                    .child(text_field(&self.remote_name, false, window, cx))
                    .children(
                        name_error
                            .filter(|error| !error.is_empty())
                            .map(|error| hint_line(error, true, false, &palette)),
                    )
            }));

        let url_box = div()
            .child(target_label("Repository _URL", self.url.read(cx).focus_handle(cx), can_edit))
            .child(text_field(&self.url, true, window, cx))
            .children(url_hides.then(|| {
                hint_line(
                    "The saved address has a sign-in that is not shown here. It stays as it is unless you change the address.",
                    false,
                    false,
                    &palette,
                )
            }));

        let account_box = show_account.then(|| {
            div()
                .child(target_label("HTTPS a_ccount", self.account.read(cx).focus_handle(cx), can_edit))
                .child(self.account.clone())
                .child(hint_line(
                    if loading_accounts {
                        "Reading GitHub accounts…"
                    } else {
                        "Stored as the user name in the remote URL. The app uses the sign-in saved for this account. No password is stored."
                    },
                    false,
                    false,
                    &palette,
                ))
        });

        let (own_offered, own_on, own_hint, shows_forget) = {
            let dialog = self.dialog.read(cx);
            (
                dialog.offers_own_sign_in(cx),
                dialog.own_sign_in(),
                dialog.own_sign_in_hint(),
                dialog.shows_forget_sign_in(),
            )
        };
        let (own_dialog, forget_dialog) = (self.dialog.clone(), self.dialog.clone());
        let own_box = own_offered.then(|| {
            div()
                .child(
                    CheckBox::new("repo-own-sign-in", "Use a sign-in of its own for this repository", own_on)
                        .help(own_hint.clone())
                        .enabled(can_edit)
                        .focus(&self.own_sign_in)
                        .on_toggle(move |on, _, cx| own_dialog.update(cx, |dialog, cx| dialog.set_own_sign_in(on, cx))),
                )
                .child(hint_line(own_hint, false, true, &palette))
                .children(shows_forget.then(|| {
                    div().flex().flex_row().mt(px(6.)).child(
                        Button::marked("repo-forget-sign-in", "Forget sign-in")
                            .focus(&self.forget_sign_in)
                            .enabled(can_edit)
                            .on_press(move |_, cx| forget_dialog.update(cx, |dialog, cx| dialog.forget_sign_in(cx))),
                    )
                }))
        });

        let (check_dialog, accounts_dialog, website_dialog) =
            (self.dialog.clone(), self.dialog.clone(), self.dialog.clone());
        let buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .mb(px(2.))
            .child(
                Button::marked("repo-check", "Chec_k connection")
                    .focus(&self.check)
                    .enabled(can_check)
                    .tooltip("Connect to the saved URL with the saved authentication. Nothing is changed.")
                    .on_press(move |_, cx| check_dialog.update(cx, |dialog, cx| dialog.check_connection(cx))),
            )
            .children(show_github.then(|| {
                Button::marked("repo-github-accounts", "_GitHub accounts…")
                    .focus(&self.accounts)
                    .enabled(can_edit)
                    .tooltip("Sign in to or forget the saved GitHub accounts")
                    .on_press(move |_, cx| {
                        RepositorySettingsDialog::show_github_accounts_dialog(&accounts_dialog, cx).detach()
                    })
            }))
            .child(icon_button(
                "repo-website",
                ic::GLOBE,
                "Open the repository website",
                false,
                can_check,
                Some(&self.website),
                move |_, cx| website_dialog.update(cx, |dialog, cx| dialog.open_website(cx)),
                window,
                cx,
            ));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .child(target_label("_Alias", self.alias.read(cx).focus_handle(cx), true))
                    .child(text_field(&self.alias, false, window, cx))
                    .child(hint_line(
                        "The name shown in the repository list and the title. Empty uses the folder name.",
                        false,
                        false,
                        &palette,
                    )),
            )
            .child(identity_box)
            .children(speed_box)
            .children(refresh_box)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(remote_head)
                    .child(remote_row)
                    .child(url_box)
                    .child(self.authentication.clone())
                    .children(
                        remote_error
                            .filter(|error| !error.is_empty())
                            .map(|error| hint_line(error, true, false, &palette).mt(px(-8.))),
                    )
                    .children(account_box)
                    .children(own_box)
                    .child(buttons),
            )
    }
}
