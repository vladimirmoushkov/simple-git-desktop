//! The body of the commit identities manager: the profiles list with Add, Edit and Remove, and the identities detected
//! on this computer. Port of `Views/Dialogs/IdentitiesDialogView.axaml(.cs)`. Double click or Enter on a row edits it,
//! Delete removes it. (The access keys of the labels have no counterpart in GPUI.)
//!
//! Accessibility: the list is "Commit identity profiles" (C#'s name), each row named "name, email"; each detected
//! identity is a group named by its caption, with its "Add <caption>" button.

use gpui::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::settings::IdentitiesDialog;

use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::{Button, ListBox, field_label, hint_line};
use crate::palette::Palette;

pub struct IdentitiesView {
    dialog: Entity<IdentitiesDialog>,
    list: FocusHandle,
    add: FocusHandle,
    edit: FocusHandle,
    remove: FocusHandle,
    suggestions: Vec<FocusHandle>,
    _subscription: Subscription,
}

impl IdentitiesView {
    pub fn new(dialog: Entity<IdentitiesDialog>, cx: &mut Context<Self>) -> Self {
        Self {
            list: cx.focus_handle(),
            add: cx.focus_handle().tab_stop(true),
            edit: cx.focus_handle().tab_stop(true),
            remove: cx.focus_handle().tab_stop(true),
            suggestions: Vec::new(),
            _subscription: cx.observe(&dialog, |_, _, cx| cx.notify()),
            dialog,
        }
    }

    /// The profiles list (the dialog opens on it).
    pub fn first_focus(&self) -> Option<FocusHandle> {
        Some(self.list.clone())
    }
}

impl Render for IdentitiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (entries, selected, suggestions) = {
            let editor = &self.dialog.read(cx).editor;
            let entries: Vec<(String, String)> =
                editor.entries().iter().map(|entry| (entry.name().to_string(), entry.email().to_string())).collect();
            (entries, editor.selected(), editor.suggestions().to_vec())
        };
        while self.suggestions.len() < suggestions.len() {
            self.suggestions.push(cx.focus_handle().tab_stop(true));
        }
        let has_selection = selected.is_some();
        let rows = entries.clone();
        let names = entries.clone();
        let list = ListBox::new(
            "profiles",
            "Commit identity profiles",
            &self.list,
            entries.len(),
            selected,
            move |index| {
                let (name, email) = &names[index];
                format!("{name}, {email}").into()
            },
            move |index, _, palette| {
                let (name, email) = &rows[index];
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .px(px(6.))
                    .py(px(3.))
                    .text_size(px(13.))
                    .child(div().truncate().font_weight(gpui::FontWeight::MEDIUM).child(name.clone()))
                    .child(div().truncate().text_color(palette.text_muted).child(email.clone()))
                    .into_any_element()
            },
        )
        .height(132., 220.)
        .empty("No profiles yet. Add one, or add a detected identity below.")
        .on_select({
            let dialog = self.dialog.clone();
            move |index, _, cx| dialog.update(cx, |dialog, cx| dialog.select(Some(index), cx))
        })
        .on_activate({
            let dialog = self.dialog.clone();
            move |index, _, cx| IdentitiesDialog::edit(&dialog, Some(index), cx).detach()
        })
        .on_remove({
            let dialog = self.dialog.clone();
            move |index, _, cx| IdentitiesDialog::remove(&dialog, Some(index), cx).detach()
        });

        let (add_dialog, edit_dialog, remove_dialog) = (self.dialog.clone(), self.dialog.clone(), self.dialog.clone());
        let buttons = div()
            .flex()
            .flex_row()
            .gap(px(6.))
            .mt(px(8.))
            .child(
                Button::marked("identity-add", "_Add…")
                    .focus(&self.add)
                    .tooltip("Add a profile")
                    .on_press(move |_, cx| IdentitiesDialog::add(&add_dialog, cx).detach()),
            )
            .child(
                Button::marked("identity-edit", "_Edit…")
                    .focus(&self.edit)
                    .enabled(has_selection)
                    .tooltip("Edit the selected profile")
                    .on_press(move |_, cx| {
                        let selected = edit_dialog.read(cx).editor.selected();
                        IdentitiesDialog::edit(&edit_dialog, selected, cx).detach();
                    }),
            )
            .child(
                Button::marked("identity-remove", "_Remove…")
                    .focus(&self.remove)
                    .enabled(has_selection)
                    .tooltip("Remove the selected profile")
                    .on_press(move |_, cx| {
                        let selected = remove_dialog.read(cx).editor.selected();
                        IdentitiesDialog::remove(&remove_dialog, selected, cx).detach();
                    }),
            );

        let detected: Option<AnyElement> = (!suggestions.is_empty()).then(|| {
            let cards = suggestions.iter().enumerate().map(|(index, suggestion)| {
                let caption = suggestion.caption();
                let group = format!("detected-{index}");
                let focus = self.suggestions[index].clone();
                let shown = focus.contains_focused(window, cx);
                let dialog = self.dialog.clone();
                let picked = suggestion.clone();
                div()
                    .id(("detected", index))
                    .a11y(A11y::group(caption.clone()))
                    .group(group.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .rounded(px(6.))
                    .bg(palette.panel_alt_bg)
                    .px(px(10.))
                    .py(px(7.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .text_size(px(13.))
                            .child(div().truncate().child(a11y::text("caption", caption.clone())))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(palette.text_muted)
                                    .child(a11y::text("source", suggestion.source.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ml(px(8.))
                            .opacity(if shown { 1. } else { 0. })
                            .group_hover(group, |style| style.opacity(1.))
                            .child(
                                Button::new(("identity-suggestion", index), "Add")
                                    .focus(&focus)
                                    .tooltip("Save this identity as a profile")
                                    .accessible_name(format!("Add {caption}"))
                                    .on_press(move |_, cx| {
                                        dialog.update(cx, |dialog, cx| dialog.add_suggestion(&picked, cx))
                                    }),
                            ),
                    )
            });
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(field_label("Detected on this computer", &palette).mb(px(0.)))
                .child(div().flex().flex_col().gap(px(4.)).children(cards))
                .child(hint_line("Detected identities are not saved unless you add them.", false, false, &palette))
                .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().child(field_label("Profiles", &palette)).child(list).child(buttons))
            .children(detected)
    }
}
