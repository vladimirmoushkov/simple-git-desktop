//! The body of the GitHub accounts dialog: where the sign-ins are kept, the saved accounts, Sign in and Forget, and the
//! status. Port of `Views/Dialogs/GitHubAccountsDialogView.axaml`; signing in opens the sign-in dialog (no browser).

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
    _subscription: Subscription,
}

impl GitHubAccountsView {
    pub fn new(dialog: Entity<GitHubAccountsDialog>, cx: &mut Context<Self>) -> Self {
        Self {
            list: cx.focus_handle(),
            sign_in: cx.focus_handle().tab_stop(true),
            forget: cx.focus_handle().tab_stop(true),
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
        let (store, accounts, selected, can_sign_in, sign_in_tip, can_forget, working, status, status_error, is_empty) = {
            let dialog = self.dialog.read(cx);
            let accounts = dialog.accounts().to_vec();
            let selected =
                dialog.selected_account().and_then(|name| accounts.iter().position(|account| account == name));
            (
                dialog.store_text(),
                accounts,
                selected,
                dialog.can_sign_in(),
                dialog.sign_in_tooltip(),
                dialog.can_forget(),
                dialog.is_working(),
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
        let (sign_in_dialog, forget_dialog) = (self.dialog.clone(), self.dialog.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_size(px(13.)).child(a11y::text("store", store)))
            .child(div().child(target_label("Sa_ved accounts", self.list.clone(), true)).child(list))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(
                        Button::marked("github-sign-in", "_Sign in…")
                            .focus(&self.sign_in)
                            .enabled(can_sign_in)
                            .tooltip(sign_in_tip)
                            .on_press(move |_, cx| GitHubAccountsDialog::sign_in(&sign_in_dialog, cx).detach()),
                    )
                    .child(
                        Button::marked("github-forget", "_Forget…")
                            .focus(&self.forget)
                            .enabled(can_forget)
                            .tooltip("Forget the selected account's saved sign-in")
                            .on_press(move |_, cx| GitHubAccountsDialog::forget(&forget_dialog, cx).detach()),
                    ),
            )
            .child(status_strip("github-spinner", working, status, status_error, None, &palette))
    }
}
