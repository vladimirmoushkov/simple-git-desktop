//! The generic body of a form dialog: label above, the field, hint or error below. Port of the form
//! `DataTemplate`s of `Views/Dialogs/DialogHost.axaml` (`TextField`, `PathField`, `ChoiceField`, `CheckField`,
//! `NoteField`, and the authentication, which has a view of its own). It works for every `FormModel` dialog (the header's, the stash dialog, the identity form).
//!
//! The model owns the values. A widget tells it about a change through `dialogs::form::edit` (which also clears the
//! dialog's error); every frame the widgets take the model's text, choice, items and enabled state back, so values the
//! dialog sets itself (a suggested folder, items that arrived behind the open dialog) show at once. While the dialog
//! is busy the fields are disabled (C#: the body's `IsEnabled="{Binding !IsBusy}"`).
//!
//! Accessibility: every field is named by its label (C#: `AutomationProperties.Name="{Binding Label}"`); a check box
//! and a text field get the hint (or the shown error) as help text; a note is text. Each field sits in its own id scope
//! (`field:<n>`), so equal hint texts of two fields stay two nodes.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use sgd_workspace::dialogs::form::edit;
use sgd_workspace::dialogs::{DialogModel, FieldId, FieldKind, FormModel, PathPickMode};
use sgd_workspace::platform::FilePicker;
use sgd_workspace::settings::AuthenticationFields;

use super::authentication_view::{AuthenticationView, AuthenticationViewEvent};

use crate::controls::a11y;
use crate::controls::{
    CheckBox, DropItem, Dropdown, DropdownEvent, TextArea, TextAreaEvent, hint_line, icon_button, target_label,
    text_field,
};
use crate::kit::ic;
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent};

/// What the dialogs need from the platform (set once by the app's start; tests set a fake).
#[derive(Clone)]
pub struct DialogPlatform {
    pub files: Rc<dyn FilePicker>,
}

impl Global for DialogPlatform {}

enum Widget {
    Text { input: Entity<TextInput>, mono: bool },
    Area(Entity<TextArea>),
    Path { input: Entity<TextInput>, browse: FocusHandle },
    Choice(Entity<Dropdown>),
    Check(FocusHandle),
    Note,
    Authentication { fields: Entity<AuthenticationFields>, view: Entity<AuthenticationView> },
}

pub struct FormView<D: FormModel> {
    dialog: Entity<D>,
    widgets: HashMap<FieldId, Widget>,
    _subscriptions: Vec<Subscription>,
}

impl<D: FormModel> FormView<D> {
    pub fn new(dialog: Entity<D>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe(&dialog, |_, _, cx| cx.notify())];
        let mut widgets = HashMap::new();
        let fields: Vec<(FieldId, WidgetPlan)> = dialog
            .read(cx)
            .form()
            .fields()
            .map(|(id, field)| (id, WidgetPlan::of(field.kind(), field.label())))
            .collect();
        for (id, plan) in fields {
            let widget = match plan {
                WidgetPlan::Text { label, placeholder, multiline, monospace } if multiline => {
                    let area = cx.new(|cx| {
                        let area = TextArea::new(label, placeholder.unwrap_or_default(), cx);
                        if monospace { area.mono() } else { area }
                    });
                    subscriptions.push(cx.subscribe(&area, move |this, area, _: &TextAreaEvent, cx| {
                        let text = area.read(cx).text().to_string();
                        this.change(cx, |form| form.set_text(id, text));
                    }));
                    Widget::Area(area)
                }
                WidgetPlan::Text { placeholder, monospace, .. } => Widget::Text {
                    input: Self::new_input(id, placeholder.unwrap_or_default(), &mut subscriptions, cx),
                    mono: monospace,
                },
                WidgetPlan::Path => Widget::Path {
                    input: Self::new_input(id, SharedString::default(), &mut subscriptions, cx),
                    browse: cx.focus_handle().tab_stop(true),
                },
                WidgetPlan::Choice(label) => {
                    // A long list (New worktree's "Start from") gets a filter field.
                    let dropdown =
                        cx.new(|cx| Dropdown::new(("choice", id_index(id)), label, cx).searchable("Type to filter"));
                    subscriptions.push(cx.subscribe(&dropdown, move |this, _, event: &DropdownEvent, cx| {
                        let DropdownEvent::Selected(key) = event;
                        let key = key.clone();
                        this.change(cx, |form| form.select(id, Some(&key)));
                    }));
                    Widget::Choice(dropdown)
                }
                WidgetPlan::Check => Widget::Check(cx.focus_handle().tab_stop(true)),
                WidgetPlan::Note => Widget::Note,
                WidgetPlan::Authentication(fields) => {
                    let view = cx.new(|cx| AuthenticationView::new(fields.clone(), cx));
                    // (Enter and Esc in the key's box, as in the form's own boxes)
                    subscriptions.push(cx.subscribe(
                        &view,
                        |this, _, event: &AuthenticationViewEvent, cx| match event {
                            AuthenticationViewEvent::Confirm => this.dialog.activate_default(cx),
                            AuthenticationViewEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
                        },
                    ));
                    Widget::Authentication { fields, view }
                }
            };
            widgets.insert(id, widget);
        }
        Self { dialog, widgets, _subscriptions: subscriptions }
    }

    fn new_input(
        id: FieldId,
        placeholder: SharedString,
        subscriptions: &mut Vec<Subscription>,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(placeholder, cx).tab_stop(true));
        subscriptions.push(cx.subscribe(&input, move |this, input, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().to_string();
                this.change(cx, |form| form.set_text(id, text));
            }
            // Enter in a single-line field runs the default action; Esc cancels (C#: the host's key handler).
            TextInputEvent::Confirm => this.dialog.activate_default(cx),
            TextInputEvent::Cancel => DialogActions::cancel(&this.dialog, cx),
        }));
        input
    }

    fn change<R>(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut sgd_workspace::dialogs::Form) -> R) -> R {
        self.dialog.update(cx, |dialog, cx| edit(dialog, cx, change))
    }

    /// The handle of the first visible, enabled text box, drop-down or check box (the host's initial focus).
    pub fn first_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        let dialog = self.dialog.read(cx);
        dialog.form().fields().find_map(|(id, field)| {
            if !field.visible || !field.enabled {
                return None;
            }
            match self.widgets.get(&id)? {
                Widget::Text { input, .. } | Widget::Path { input, .. } => {
                    Some(input.read(cx).focus_handle_ref().clone())
                }
                Widget::Area(area) => Some(gpui::Focusable::focus_handle(area.read(cx), cx)),
                Widget::Choice(dropdown) => Some(gpui::Focusable::focus_handle(dropdown.read(cx), cx)),
                Widget::Check(handle) => Some(handle.clone()),
                Widget::Note => None,
                Widget::Authentication { view, .. } => Some(view.read(cx).first_focus(cx)),
            }
        })
    }

    fn browse(&mut self, id: FieldId, cx: &mut Context<Self>) {
        let Some(platform) = cx.try_global::<DialogPlatform>().cloned() else { return };
        let (mode, label, start, file_name, filters) = {
            let form = self.dialog.read(cx).form();
            let field = form.field(id);
            let FieldKind::Path(path) = field.kind() else { return };
            (path.mode, field.label().clone(), path.browse_start(), path.file_name(), path.filters.clone())
        };
        let task = match mode {
            PathPickMode::Folder => platform.files.pick_folder(&label, start.as_deref(), cx),
            PathPickMode::OpenFile => platform.files.pick_file(&label, start.as_deref(), &filters, cx),
            PathPickMode::SaveFile => {
                platform.files.pick_save_file(&label, file_name.as_deref(), start.as_deref(), &filters, cx)
            }
        };
        cx.spawn(async move |this, cx| match task.await {
            Ok(Some(path)) => {
                this.update(cx, |this, cx| this.change(cx, |form| form.set_text(id, path))).ok();
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("the file dialog failed: {error:#}");
                // In the dialog's error line; the box stays usable and the next change of the form clears it.
                this.update(cx, |this, cx| {
                    this.dialog.update(cx, |dialog, cx| {
                        dialog.dialog_mut().error = Some(error.to_string());
                        cx.notify();
                    })
                })
                .ok();
            }
        })
        .detach();
    }
}

fn id_index(id: FieldId) -> usize {
    // `FieldId` is the field's position; its hash is stable per form, which is all an element id needs.
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish() as usize
}

enum WidgetPlan {
    Text { label: SharedString, placeholder: Option<SharedString>, multiline: bool, monospace: bool },
    Path,
    Choice(SharedString),
    Check,
    Note,
    Authentication(Entity<AuthenticationFields>),
}

impl WidgetPlan {
    fn of(kind: &FieldKind, label: &SharedString) -> Self {
        match kind {
            FieldKind::Text(text) => Self::Text {
                label: label.clone(),
                placeholder: text.placeholder.clone(),
                multiline: text.multiline,
                monospace: text.monospace,
            },
            FieldKind::Path(_) => Self::Path,
            FieldKind::Choice(_) => Self::Choice(label.clone()),
            FieldKind::Check(_) => Self::Check,
            FieldKind::Note(_) => Self::Note,
            FieldKind::Authentication(fields) => Self::Authentication(fields.clone()),
        }
    }
}

use sgd_workspace::dialogs::DialogActions;

impl<D: FormModel> Render for FormView<D> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let busy = self.dialog.read(cx).dialog().is_busy();
        // Phase 1: take what the model says (values, items, enabled flags) into plain data and push it to the widgets.
        struct Row {
            id: FieldId,
            label: SharedString,
            hint: Option<SharedString>,
            has_error: bool,
            enabled: bool,
            checked: bool,
            note: Option<SharedString>,
            browse_tooltip: &'static str,
        }
        let mut rows = Vec::new();
        {
            let dialog = self.dialog.read(cx);
            for (id, field) in dialog.form().fields() {
                if !field.visible {
                    continue;
                }
                let note = match field.kind() {
                    FieldKind::Note(text) => Some(text.clone()),
                    _ => None,
                };
                rows.push(Row {
                    id,
                    label: field.label().clone(),
                    hint: field.hint_or_error(),
                    has_error: field.has_shown_error(),
                    enabled: field.enabled && !busy,
                    checked: matches!(field.kind(), FieldKind::Check(check) if check.checked()),
                    note,
                    browse_tooltip: match field.kind() {
                        FieldKind::Path(path) => path.browse_tooltip(),
                        _ => "",
                    },
                });
            }
        }
        for row in &rows {
            let (text, items, selected) = {
                let form = self.dialog.read(cx).form();
                match form.field(row.id).kind() {
                    FieldKind::Choice(choice) => (
                        String::new(),
                        choice.items().iter().map(|item| DropItem::new(item.key.clone(), item.label.clone())).collect(),
                        choice.selected().map(|item| item.key.clone()),
                    ),
                    _ => (form.text(row.id).to_string(), Vec::new(), None),
                }
            };
            match self.widgets.get(&row.id) {
                Some(Widget::Text { input, .. }) | Some(Widget::Path { input, .. }) => input.update(cx, |input, cx| {
                    input.sync_text(&text, cx);
                    input.set_disabled(!row.enabled, cx);
                    input.set_label(row.label.clone(), cx);
                    input.set_help(row.hint.clone().unwrap_or_default(), cx);
                }),
                Some(Widget::Area(area)) => area.update(cx, |area, cx| {
                    area.sync_text(&text, cx);
                    area.set_disabled(!row.enabled, cx);
                }),
                Some(Widget::Choice(dropdown)) => {
                    dropdown.update(cx, |dropdown, cx| dropdown.sync(&items, selected.as_ref(), row.enabled, cx))
                }
                Some(Widget::Authentication { fields, .. }) => {
                    fields.update(cx, |fields, cx| fields.set_enabled(row.enabled, cx))
                }
                _ => {}
            }
        }
        // Phase 2: the elements.
        let mut children: Vec<AnyElement> = Vec::new();
        for row in rows {
            let Some(widget) = self.widgets.get(&row.id) else { continue };
            let id = row.id;
            let hint = row.hint.clone().filter(|hint| !hint.is_empty());
            let label = |focus| {
                // Form fields carry plain labels for validation and file pickers. Use the same
                // letters as Repository settings, and the initial of each other form caption.
                let caption = match row.label.as_ref() {
                    "Repository URL" => "Repository _URL".to_string(),
                    text => format!("_{}", text.replace('_', "__")),
                };
                target_label(&caption, focus, row.enabled)
            };
            let element: AnyElement = match widget {
                Widget::Text { input, mono } => div()
                    .child(label(input.read(cx).focus_handle(cx)))
                    .child(text_field(input, *mono, window, cx))
                    .children(hint.map(|hint| hint_line(hint, row.has_error, false, &palette)))
                    .into_any_element(),
                Widget::Area(area) => div()
                    .child(label(area.read(cx).focus_handle(cx)))
                    .child(area.clone())
                    .children(hint.map(|hint| hint_line(hint, row.has_error, false, &palette)))
                    .into_any_element(),
                Widget::Path { input, browse } => {
                    let tooltip = row.browse_tooltip;
                    let enabled = row.enabled;
                    let view = cx.entity().downgrade();
                    div()
                        .child(label(input.read(cx).focus_handle(cx)))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(div().flex_1().min_w(px(0.)).child(text_field(input, false, window, cx)))
                                .child(icon_button(
                                    ("browse", id_index(id)),
                                    ic::FOLDER_OPEN,
                                    tooltip,
                                    false,
                                    enabled,
                                    Some(browse),
                                    move |_, cx| {
                                        view.update(cx, |this, cx| this.browse(id, cx)).ok();
                                    },
                                    window,
                                    cx,
                                )),
                        )
                        .children(hint.map(|hint| hint_line(hint, row.has_error, false, &palette)))
                        .into_any_element()
                }
                Widget::Choice(dropdown) => div()
                    .child(label(dropdown.read(cx).focus_handle(cx)))
                    .child(dropdown.clone())
                    .children(hint.map(|hint| hint_line(hint, row.has_error, false, &palette)))
                    .into_any_element(),
                Widget::Check(handle) => {
                    let dialog = self.dialog.clone();
                    // A check box in a form is 32 px high where the field above it ends 14 px before (the rendered C#
                    // dialogs: 16 px from the field to the box, 4 px more below it than the box's own 24).
                    div()
                        .child(
                            div().py(px(4.)).child(
                                CheckBox::new(("check", id_index(id)), row.label.clone(), row.checked)
                                    .help(row.hint.clone().unwrap_or_default())
                                    .enabled(row.enabled)
                                    .focus(handle)
                                    .on_toggle(move |checked, _, cx| {
                                        dialog.update(cx, |dialog, cx| {
                                            edit(dialog, cx, |form| form.set_checked(id, checked))
                                        });
                                    }),
                            ),
                        )
                        .children(hint.map(|hint| hint_line(hint, false, true, &palette)))
                        .into_any_element()
                }
                Widget::Note => div()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(a11y::text("note", row.note.unwrap_or_default()))
                    .into_any_element(),
                Widget::Authentication { fields, view } => {
                    // Why the dialog cannot be accepted: the line under the fields, as in the repository settings.
                    let problem = fields.read(cx).shown_problem().filter(|_| row.enabled);
                    div()
                        .child(view.clone())
                        .children(problem.map(|problem| hint_line(problem, true, false, &palette)))
                        .into_any_element()
                }
            };
            children.push(div().id(("field", id_index(id))).child(element).into_any_element());
        }
        div().flex().flex_col().gap(px(14.)).children(children)
    }
}

/// Builds the body of a form dialog.
pub fn form_body<D: FormModel + DialogModel>(dialog: Entity<D>, cx: &mut gpui::App) -> super::host::DialogBody {
    let view = cx.new(|cx| FormView::new(dialog, cx));
    super::host::DialogBody::new(view, |view: &FormView<D>, cx| view.first_focus(cx))
}
