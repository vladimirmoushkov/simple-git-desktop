//! The body of the Settings dialog: the Git engine (a read-only row: the app has its own), Editor, default commit identity, Theme and the About group. Port of
//! `Views/Dialogs/SettingsDialogView.axaml`.

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, prelude::*, px,
};
use sgd_workspace::commands::settings_commands;
use sgd_workspace::dialogs::DialogActions as _;
use sgd_workspace::platform::ThemePreference;
use sgd_workspace::settings::{SettingsDialog, TrustKind};

use super::command_button;
use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::{
    Button, CheckBox, ComboText, ComboTextEvent, DropItem, Dropdown, DropdownEvent, Segment, field_label,
    group_heading, hint_line, icon_button, live_hint_line, segments, target_label,
};
use crate::kit::{ic, icon};
use crate::palette::Palette;

pub struct SettingsView {
    dialog: Entity<SettingsDialog>,
    editor: Entity<ComboText>,
    identity: Entity<Dropdown>,
    browse_editor: FocusHandle,
    edit_identities: FocusHandle,
    themes: [FocusHandle; 3],
    copy_diagnostics: FocusHandle,
    updates: FocusHandle,
    scroll: gpui::ScrollHandle,
    last_focus: Option<FocusHandle>,
    /// The Remove buttons of the trust rows, each a tab stop.
    trust_stops: Vec<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(dialog: Entity<SettingsDialog>, scroll: &gpui::ScrollHandle, cx: &mut Context<Self>) -> Self {
        let editor_placeholder = dialog.read(cx).editor_placeholder();
        let editor = cx.new(|cx| ComboText::new("settings-editor", "Editor", editor_placeholder, true, cx));
        let identity = cx.new(|cx| Dropdown::new("settings-identity", "Default commit identity", cx));
        let mut subscriptions = vec![cx.observe(&dialog, |_, _, cx| cx.notify())];
        if let Some(commands) = cx.try_global::<super::DialogCommands>().map(|commands| commands.0.clone()) {
            subscriptions.push(cx.observe(&commands, |_, _, cx| cx.notify()));
        }
        subscriptions.push(cx.subscribe(&editor, |this, _, event: &ComboTextEvent, cx| match event {
            ComboTextEvent::Changed(text) => this.dialog.update(cx, |dialog, cx| dialog.set_editor_path(text, cx)),
            ComboTextEvent::Confirm => this.dialog.activate_default(cx),
            ComboTextEvent::Cancel => this.dialog.cancel(cx),
            ComboTextEvent::Opened => {}
        }));
        subscriptions.push(cx.subscribe(&identity, |this, _, event: &DropdownEvent, cx| {
            let DropdownEvent::Selected(key) = event;
            let Ok(index) = key.parse::<usize>() else { return };
            this.dialog.update(cx, |dialog, cx| {
                if let Some(choice) = dialog.identity_choices().get(index).cloned() {
                    dialog.set_default_identity(choice, cx);
                }
            });
        }));
        let copy_diagnostics = cx.focus_handle().tab_stop(true);
        let updates = cx.focus_handle().tab_stop(true);
        Self {
            dialog,
            editor,
            identity,
            browse_editor: cx.focus_handle().tab_stop(true),
            edit_identities: cx.focus_handle().tab_stop(true),
            themes: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            copy_diagnostics,
            updates,
            scroll: scroll.clone(),
            last_focus: None,
            trust_stops: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The editor box (the dialog opens on it; the Git engine row is text).
    pub fn first_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        Some(self.editor.read(cx).focus_handle(cx))
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The scroll surface belongs to DialogHost. Request the new offset before its
        // prepaint, including when a headless/inactive window receives no native focus events.
        // Only act on a focus transition so the user can still scroll freely afterwards.
        let focus = window.focused(cx);
        if self.last_focus != focus {
            self.last_focus = focus;
            if self.copy_diagnostics.is_focused(window) || self.updates.is_focused(window) {
                self.scroll.scroll_to_bottom();
            } else if self.editor.read(cx).focus_handle(cx).is_focused(window) || self.browse_editor.is_focused(window)
            {
                self.scroll.set_offset(Default::default());
            }
        }
        let palette = *Palette::get(cx);
        let (
            git_engine,
            git_engine_hint,
            editor_path,
            editor_candidates,
            editor_error,
            editor_hint,
            choices,
            chosen,
            theme,
        ) = {
            let dialog = self.dialog.read(cx);
            let choices = dialog.identity_choices().to_vec();
            let chosen = choices.iter().position(|choice| choice == dialog.default_identity());
            (
                dialog.git_engine_text(),
                dialog.git_engine_hint(),
                dialog.editor_path().to_string(),
                dialog.editor_candidates().to_vec(),
                dialog.editor_error().map(str::to_string),
                dialog.editor_hint().map(str::to_string),
                choices,
                chosen,
                dialog.theme(),
            )
        };
        self.editor.update(cx, |combo, cx| combo.sync(&editor_path, &editor_candidates, true, cx));
        let items: Vec<DropItem> = choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                DropItem::new(index.to_string(), choice.caption.clone()).detail(choice.detail.clone())
            })
            .collect();
        let chosen_key = chosen.map(|index| SharedString::from(index.to_string()));
        self.identity.update(cx, |dropdown, cx| dropdown.sync(&items, chosen_key.as_ref(), true, cx));

        let dialog = self.dialog.read(cx);
        let (has_identity_edits, about, licence, edition, diagnostics_hint) = (
            dialog.has_identity_edits(),
            dialog.about_text().to_string(),
            dialog.licence_text(),
            dialog.edition_text().to_string(),
            dialog.diagnostics_hint().to_string(),
        );
        let show_updates = dialog.show_check_for_updates(cx);
        let (updates_label, updates_hint, updates_on) =
            (dialog.check_for_updates_label(), dialog.check_for_updates_hint(), dialog.check_for_updates());
        let view = cx.entity().downgrade();

        let path_row = |combo: &Entity<ComboText>,
                        id: &'static str,
                        tooltip: &'static str,
                        focus: &FocusHandle,
                        browse: fn(&mut SettingsDialog, &mut Context<SettingsDialog>),
                        window: &Window,
                        cx: &gpui::App| {
            let view = view.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(div().flex_1().min_w(px(0.)).child(combo.clone()))
                .child(icon_button(
                    id,
                    ic::FOLDER_OPEN,
                    tooltip,
                    false,
                    true,
                    Some(focus),
                    move |_, cx| {
                        view.update(cx, |this, cx| this.dialog.update(cx, browse)).ok();
                    },
                    window,
                    cx,
                ))
        };
        let message = |error: Option<String>, hint: Option<String>| match (error, hint) {
            (Some(error), _) => Some(hint_line(error, true, false, &palette)),
            (None, Some(hint)) => Some(hint_line(hint, false, false, &palette)),
            _ => None,
        };

        // The app reads and writes repositories itself: there is no Git program to choose, only this fact.
        let git_box = div()
            .child(field_label("Git engine", &palette))
            .child(div().text_size(px(13.)).child(a11y::text("git-engine", git_engine)))
            .child(hint_line(git_engine_hint, false, false, &palette));
        let editor_box = div()
            .child(target_label("_Editor", self.editor.read(cx).focus_handle(cx), true))
            .child(path_row(
                &self.editor,
                "browse-editor",
                "Choose an editor",
                &self.browse_editor,
                SettingsDialog::browse_editor,
                window,
                cx,
            ))
            .children(message(editor_error, editor_hint));

        let dialog_entity = self.dialog.clone();
        let identity_box = div()
            .child(target_label("Default commit _identity", self.identity.read(cx).focus_handle(cx), true))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w(px(0.)).child(self.identity.clone()))
                    .child(
                        Button::marked("edit-identities", "E_dit identities…")
                            .focus(&self.edit_identities)
                            .tooltip("Add, edit or remove commit identity profiles")
                            .on_press(move |_, cx| {
                                SettingsDialog::edit_identities(&dialog_entity, cx).detach();
                            }),
                    ),
            )
            .child(hint_line(
                if has_identity_edits {
                    "Identity changes are saved when you save Settings."
                } else {
                    "Commits use this identity unless Git's worktree or repository configuration, or the repository's own setting, supplies one."
                },
                false,
                false,
                &palette,
            ));

        let trust_rows = self.dialog.read(cx).trust_rows(cx);
        while self.trust_stops.len() < trust_rows.len() {
            self.trust_stops.push(cx.focus_handle().tab_stop(true));
        }
        let trust_hint = self.dialog.read(cx).trust_hint();
        let trust_box = div().flex().flex_col().gap(px(8.)).child(group_heading("Sign-in and trust", &palette)).child(
            if trust_rows.is_empty() {
                hint_line(trust_hint, false, false, &palette).into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(trust_rows.iter().enumerate().map(|(index, row)| {
                        let dialog = self.dialog.clone();
                        let remove = row.clone();
                        let key = format!("{}:{}", row.host, row.port);
                        div()
                            .id(("trust-row", index))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(
                                if row.kind == TrustKind::WindowsAccount { ic::USER } else { ic::LOCK },
                                14.,
                                palette.text_muted,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.))
                                            .child(a11y::text(format!("trust-{key}"), row.title.clone())),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(palette.text_muted)
                                            .child(a11y::text(format!("trust-detail-{key}"), row.detail.clone())),
                                    ),
                            )
                            .child(icon_button(
                                ("trust-remove", index),
                                ic::TRASH,
                                row.remove_tooltip(),
                                true,
                                true,
                                Some(&self.trust_stops[index]),
                                move |_, cx| dialog.update(cx, |dialog, cx| dialog.remove_trust(&remove, cx)),
                                window,
                                cx,
                            ))
                    }))
                    .into_any_element()
            },
        );

        let theme_segment = |index: usize,
                             id: &'static str,
                             label: &'static str,
                             icon: &'static str,
                             value: ThemePreference,
                             tip: &'static str| {
            let dialog = self.dialog.clone();
            Segment::new(id, label, icon, theme == value)
                .accessible_name(format!("{label} theme"))
                .tooltip(tip)
                .focus(&self.themes[index])
                .on_press(move |_, cx| dialog.update(cx, |dialog, cx| dialog.set_theme(value, cx)))
        };
        let theme_box = div()
            .child(target_label("T_heme", self.themes[0].clone(), true))
            .child(div().flex().flex_row().child(segments("theme", "Theme", &palette).children([
                theme_segment(
                    0,
                    "theme-system",
                    "System",
                    ic::MONITOR,
                    ThemePreference::System,
                    "Follow the system setting",
                ),
                theme_segment(1, "theme-light", "Light", ic::SUN, ThemePreference::Light, "Light theme"),
                theme_segment(2, "theme-dark", "Dark", ic::MOON, ThemePreference::Dark, "Dark theme"),
            ])))
            .child(hint_line("Applies at once; Cancel restores the previous theme.", false, false, &palette));

        let copy_diagnostics =
            command_button("copy-diagnostics", settings_commands::COPY_DIAGNOSTICS, "Copy diagnostics", cx)
                .focus(&self.copy_diagnostics);
        let about_box = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(group_heading("About", &palette))
            .child(
                div()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(div().flex_none().text_size(px(13.)).child(a11y::text("about", about)))
                            .child(
                                div()
                                    .id("edition-text")
                                    .flex_1()
                                    .min_w(px(0.))
                                    .ml(px(8.))
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(palette.text_muted)
                                    .tooltip(crate::kit::tip(edition.clone()))
                                    .a11y(A11y::text(edition.clone()))
                                    .child(edition),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .ml(px(8.))
                                    .relative()
                                    .child(crate::kit::probe("settings:copy-diagnostics"))
                                    .child(copy_diagnostics),
                            ),
                    )
                    // C#: `LiveSetting="Polite"`, so "Copied" is announced.
                    .child(live_hint_line("diagnostics-hint", diagnostics_hint, &palette)),
            )
            .children(show_updates.then(|| {
                let dialog = self.dialog.clone();
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .relative()
                    .child(crate::kit::probe("settings:updates"))
                    .child(
                        CheckBox::marked(
                            "check-for-updates",
                            &updates_label.replace("updates", "_updates"),
                            updates_on,
                        )
                        .help(updates_hint)
                        .focus(&self.updates)
                        .on_toggle(move |on, _, cx| {
                            dialog.update(cx, |dialog, cx| dialog.set_check_for_updates(on, cx))
                        }),
                    )
                    .child(hint_line(updates_hint, false, true, &palette))
            }))
            // The legal notices (GPL-3.0 section 5(d)) end the group, as in the C# app: three muted lines.
            .child(div().flex().flex_col().gap(px(2.)).children(licence.split('\n').enumerate().map(
                |(index, line)| {
                    div()
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(a11y::text(format!("licence-{index}"), line.to_string()))
                },
            )));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(git_box)
            .child(editor_box)
            .child(identity_box)
            .child(theme_box)
            .child(trust_box)
            .child(about_box)
    }
}
