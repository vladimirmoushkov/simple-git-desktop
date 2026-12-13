//! The body of the GitHub accounts dialog: where Git Credential Manager keeps sign-ins, the saved accounts, Sign in and
//! Forget, and the status of the sign-in. Port of `Views/Dialogs/GitHubAccountsDialogView.axaml`.

use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::settings::GitHubAccountsDialog;

use crate::controls::a11y;
use crate::controls::{Button, ListBox, status_strip, target_label};
use crate::kit::{ic, icon};
use crate::palette::Palette;

pub struct GitHubAccountsView {
    dialog: Entity<GitHubAccountsDialog>,
    list: FocusHandle,
    sign_in: FocusHandle,
    forget: FocusHandle,
    cancel: FocusHandle,
    _subscription: Subscription,
}

impl GitHubAccountsView {
    pub fn new(dialog: Entity<GitHubAccountsDialog>, cx: &mut Context<Self>) -> Self {
        Self {
            list: cx.focus_handle(),
            sign_in: cx.focus_handle().tab_stop(true),
            forget: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            _subscription: cx.observe(&dialog, |_, _, cx| cx.notify()),
            dialog,
        }
    }

    /// The saved accounts list (the dialog opens on it).
    pub fn first_focus(&self) -> Option<FocusHandle> {
        Some(self.list.clone())
    }
}

impl Render for GitHubAccountsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (
            store,
            manager,
            accounts,
            selected,
            can_sign_in,
            can_forget,
            working,
            signing_in,
            status,
            status_error,
            is_empty,
        ) = {
            let dialog = self.dialog.read(cx);
            let accounts = dialog.accounts().to_vec();
            let selected =
                dialog.selected_account().and_then(|name| accounts.iter().position(|account| account == name));
            (
                dialog.store_text(),
                dialog.manager_path().filter(|path| !path.is_empty()).map(str::to_string),
                accounts,
                selected,
                dialog.can_sign_in(),
                dialog.can_forget(),
                dialog.is_working(),
                dialog.is_signing_in(),
                dialog.status().to_string(),
                dialog.status_is_error(),
                dialog.is_empty(),
            )
        };
        let rows = accounts.clone();
        let names = accounts.clone();
        let list = ListBox::new(
            "github-accounts",
            "Saved GitHub accounts",
            &self.list,
            accounts.len(),
            selected,
            move |index| names[index].clone().into(),
            move |index, _, palette| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .mx(px(6.))
                    .my(px(4.))
                    .text_size(px(13.))
                    .child(icon(ic::USER, 14., palette.text_muted))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(rows[index].clone()))
                    .into_any_element()
            },
        )
        .height(96., 200.)
        .on_select({
            let dialog = self.dialog.clone();
            let accounts = accounts.clone();
            move |index, _, cx| {
                let account = accounts.get(index).cloned();
                dialog.update(cx, |dialog, cx| dialog.select_account(account.as_deref(), cx));
            }
        });
        // The C# view repeats the empty-state caption in the live strip. Keep the list caption
        // and reserve the strip for progress, cancellation, errors and nonzero account counts.
        const EMPTY: &str = "No GitHub accounts saved";
        let list = if is_empty { list.empty(EMPTY) } else { list };
        let status = if is_empty && !status_error && status == EMPTY { String::new() } else { status };
        let (sign_in_dialog, forget_dialog, cancel_dialog) =
            (self.dialog.clone(), self.dialog.clone(), self.dialog.clone());
        let cancel = signing_in.then(|| {
            Button::marked("github-cancel-sign-in", "_Cancel sign-in")
                .compact()
                .focus(&self.cancel)
                .on_press(move |_, cx| cancel_dialog.update(cx, |dialog, _| dialog.cancel_sign_in()))
                .into_any_element()
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_size(px(13.)).child(a11y::text("store", store)))
            .children(manager.map(|path| {
                // A word joiner keeps "C:" and "\Program Files" together: the line breaker (UAX #14) allows a break
                // between them, and a drive letter alone at the end of a line reads as a defect.
                let path = path.replace(":\\", ":\u{2060}\\");
                div().text_size(px(11.)).text_color(palette.text_muted).child(a11y::text("manager", path))
            }))
            .child(div().child(target_label("Sa_ved accounts", self.list.clone(), true)).child(list))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(
                        Button::marked("github-sign-in", "_Sign in with browser")
                            .focus(&self.sign_in)
                            .enabled(can_sign_in)
                            .tooltip("Git Credential Manager opens github.com in your browser")
                            .on_press(move |_, cx| sign_in_dialog.update(cx, |dialog, cx| dialog.sign_in(cx))),
                    )
                    .child(
                        Button::marked("github-forget", "_Forget…")
                            .focus(&self.forget)
                            .enabled(can_forget)
                            .tooltip("Forget the selected account's saved sign-in")
                            .on_press(move |_, cx| GitHubAccountsDialog::forget(&forget_dialog, cx).detach()),
                    ),
            )
            .child(status_strip("github-spinner", working, status, status_error, cancel, &palette))
    }
}
