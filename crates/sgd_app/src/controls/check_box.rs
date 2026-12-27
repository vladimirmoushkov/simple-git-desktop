//! A check box. C#: the Fluent `CheckBox` with the app's palette and `MinHeight` 24: a 20 px box with a 4 px radius,
//! the accent fill and a white tick when checked, 8 px to its content, Space toggles. Accessibility: a check box
//! named by its label, with its state, `help` (C#: the field's hint as `AutomationProperties.HelpText`) and whether it
//! is enabled.

use gpui::{
    AnyElement, App, ElementId, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, actions, div, prelude::*, px,
};

use super::a11y::{A11y, AccessibleExt as _};
use super::access_keys::{self, AccessKeys, Marked};
use crate::kit::{ic, icon};
use crate::palette::Palette;

actions!(sg_check, [Toggle]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([gpui::KeyBinding::new("space", Toggle, Some("SgCheck"))]);
}

type ToggleHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct CheckBox {
    id: ElementId,
    label: SharedString,
    content: Option<AnyElement>,
    checked: bool,
    enabled: bool,
    focus: Option<FocusHandle>,
    top_aligned: bool,
    help: Option<SharedString>,
    on_toggle: Option<ToggleHandler>,
    marked: Option<Marked>,
}

impl CheckBox {
    /// `label` is the text and the accessible name.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            content: None,
            checked,
            enabled: true,
            focus: None,
            top_aligned: false,
            help: None,
            on_toggle: None,
            marked: None,
        }
    }

    /// A check box whose label carries an access-key marker ("Check for _updates"): see `Button::marked`.
    pub fn marked(id: impl Into<ElementId>, label: &str, checked: bool) -> Self {
        let marked = Marked::parse(label);
        let mut check_box = Self::new(id, marked.text.clone(), checked);
        check_box.marked = Some(marked).filter(|marked| marked.key().is_some());
        check_box
    }

    /// Other content than the plain label, beside the box (a name with a muted line under it); the box stays at the
    /// top (`CheckBox.option`).
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self.top_aligned = true;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// The help text a screen reader reads after the name (C#: `AutomationProperties.HelpText`, the hint under it).
    pub fn help(mut self, text: impl Into<SharedString>) -> Self {
        self.help = Some(text.into());
        self
    }

    /// Called with the new state when the box is clicked or Space is pressed.
    pub fn on_toggle(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for CheckBox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let enabled = self.enabled;
        let checked = self.checked;
        let focus = self.focus.map(|focus| focus.tab_stop(enabled));
        let ring = focus.as_ref().is_some_and(|focus| super::button::ring_visible(focus, window, cx));
        let (box_bg, box_border, tick) = match (checked, enabled) {
            (true, true) => (palette.accent, palette.accent, palette.accent_text),
            (true, false) => (palette.text_disabled, palette.text_disabled, palette.panel_bg),
            (false, true) => (palette.field_bg, palette.line_strong, palette.accent_text),
            (false, false) => (palette.panel_alt_bg, palette.line, palette.panel_bg),
        };
        let text_color = if enabled { palette.text } else { palette.text_disabled };
        let handler: Option<std::rc::Rc<ToggleHandler>> = self.on_toggle.map(std::rc::Rc::new);
        let help = match &self.marked {
            Some(marked) => access_keys::help_with(self.help.as_ref(), marked),
            None => self.help.clone(),
        };
        if let (Some(marked), true, Some(handler)) = (&self.marked, enabled, &handler)
            && let Some(key) = marked.key()
        {
            let handler = handler.clone();
            AccessKeys::register(
                cx,
                key,
                focus.as_ref(),
                std::rc::Rc::new(move |window, cx| handler(!checked, window, cx)),
            );
        }
        let mut row = div()
            .id(self.id)
            .key_context("SgCheck")
            .a11y(A11y::check_box(self.label.clone(), checked).help(help.unwrap_or_default()).disabled(!enabled))
            .relative()
            .flex()
            .flex_row()
            .gap(px(8.))
            .min_h(px(24.))
            .when(self.top_aligned, |d| d.items_start())
            .when(!self.top_aligned, |d| d.items_center())
            .text_size(px(13.))
            .text_color(text_color)
            .when(enabled, |d| d.cursor_pointer());
        if let Some(focus) = &focus {
            row = row.track_focus(focus);
        }
        if enabled && let Some(handler) = handler {
            let on_click = handler.clone();
            let click_focus = focus.clone();
            row = row.on_click(move |_, window, cx| {
                if let Some(focus) = &click_focus {
                    window.focus(focus, cx);
                }
                on_click(!checked, window, cx)
            });
            row = row.on_action(move |_: &Toggle, window, cx| handler(!checked, window, cx));
        }
        row.child(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(20.))
                .when(self.top_aligned, |d| d.mt(px(2.)))
                .rounded(px(4.))
                .bg(box_bg)
                .border_1()
                .border_color(box_border)
                .when(checked, |d| d.child(icon(ic::CHECK, 14., tick)))
                .when(ring, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .left(px(-3.))
                            .right(px(-3.))
                            .bottom(px(-3.))
                            .rounded(px(7.))
                            .border(px(1.5))
                            .border_color(palette.focus_ring),
                    )
                    .child(crate::kit::reveal())
                }),
        )
        .child(match self.content {
            Some(content) => div().flex_1().min_w(px(0.)).child(content).into_any_element(),
            None => match &self.marked {
                Some(marked) => div().flex_1().min_w(px(0.)).child(marked.element(access_keys::shown(window))),
                None => div().flex_1().min_w(px(0.)).child(self.label),
            }
            .into_any_element(),
        })
    }
}
