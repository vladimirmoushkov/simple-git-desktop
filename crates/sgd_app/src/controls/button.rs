//! Buttons of the dialogs. C#: the `Button` control theme in `Theme/Controls.axaml` (secondary, `.primary`, `.danger`
//! and `.icon`): 28 px high, 6 px radius, a hover and a pressed step, the disabled look by colour, a focus ring 2 px
//! outside the button that shows for keyboard focus, and for focus the app moved there by itself (a dialog's first
//! focus: C# calls `Focus(NavigationMethod.Tab)`, which shows the ring however the dialog was opened).
//!
//! Accessibility: both build an `A11y::button` node; the name is the label (or `accessible_name`), the icon button's
//! name is its tooltip (as in C#, where `ToolTip.Tip` and `AutomationProperties.Name` are the same string). A disabled
//! button says so ("unavailable"); `help` is C#'s `AutomationProperties.HelpText`.

use gpui::{
    AnyElement, App, Div, ElementId, FocusHandle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, actions, div, prelude::*,
    px,
};

use super::a11y::{A11y, AccessibleExt as _};
use super::access_keys::{self, AccessKeys, Marked};
use crate::kit::{icon, tip};
use crate::palette::Palette;

actions!(sg_button, [Press]);

/// The control the app focused by itself (a dialog's first focus); it shows its focus ring until a click.
#[derive(Default)]
struct HostFocus(Option<FocusHandle>);

impl gpui::Global for HostFocus {}

/// Focuses `handle` as C#'s `Focus(NavigationMethod.Tab)` does: the focus ring shows even when the last input was the
/// mouse. A mouse press anywhere in the window ends it (`clear_host_ring`).
pub fn focus_with_ring(handle: &FocusHandle, window: &mut Window, cx: &mut App) {
    cx.default_global::<HostFocus>().0 = Some(handle.clone());
    window.focus(handle, cx);
}

/// Tab moved the focus: a one-line text field that it came to selects its text (C#: `NavigationMethod.Tab`).
pub fn tab_moved_focus(window: &mut Window, cx: &mut App) {
    if let Some(focus) = window.focused(cx) {
        cx.default_global::<HostFocus>().0 = Some(focus);
    }
}

/// A mouse press: focus the user moves by clicking shows no ring.
pub fn clear_host_ring(cx: &mut App) {
    if let Some(host) = cx.try_global::<HostFocus>()
        && host.0.is_some()
    {
        cx.global_mut::<HostFocus>().0 = None;
    }
}

/// Whether the app (a dialog's first focus) placed focus on `focus` and no click has taken it since.
pub fn is_host_focus(focus: &FocusHandle, cx: &App) -> bool {
    cx.try_global::<HostFocus>().is_some_and(|host| host.0.as_ref() == Some(focus))
}

/// Whether a focused control draws its ring: keyboard focus, or focus the app placed there itself.
pub fn ring_visible(focus: &FocusHandle, window: &Window, cx: &App) -> bool {
    focus.is_focused(window) && (window.last_input_was_keyboard() || is_host_focus(focus, cx))
}

/// Makes a button that is drawn as a plain `div` a tab stop, as `Button` is: Enter and Space press it, and it shows
/// the focus ring 1 px outside itself. A click still runs its own `on_click`.
pub fn focus_stop(
    button: Stateful<Div>,
    focus: &FocusHandle,
    enabled: bool,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    ringed_stop(button, -3., focus, enabled, on_press, window, cx)
}

/// As [`focus_stop`], with the ring inside the button: for segments that touch, where the next one is painted over a
/// ring that reaches outside.
pub fn focus_stop_inside(
    button: Stateful<Div>,
    focus: &FocusHandle,
    enabled: bool,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    ringed_stop(button, 0., focus, enabled, on_press, window, cx)
}

#[allow(clippy::too_many_arguments)]
fn ringed_stop(
    button: Stateful<Div>,
    inset: f32,
    focus: &FocusHandle,
    enabled: bool,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let ring = enabled && ring_visible(focus, window, cx);
    let color = Palette::get(cx).focus_ring;
    button
        .relative()
        .key_context("SgButton")
        .track_focus(&focus.clone().tab_stop(enabled))
        .when(enabled, |d| d.on_action(move |_: &Press, window, cx| on_press(window, cx)))
        .when(ring, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(inset))
                    .left(px(inset))
                    .right(px(inset))
                    .bottom(px(inset))
                    .rounded(px(5. - inset))
                    .border(px(1.5))
                    .border_color(color)
                    .child(crate::kit::probe("button:focus-ring")),
            )
            .child(crate::kit::reveal())
        })
}

/// Enter and Space press the focused button (the host's Enter, which accepts the dialog, is shadowed by it).
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("enter", Press, Some("SgButton")),
        gpui::KeyBinding::new("space", Press, Some("SgButton")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The raised neutral button.
    Secondary,
    /// The one filled accent action of a view.
    Primary,
    /// A destructive action: danger text on the neutral button.
    Danger,
    /// No surface until hovered (`Button.quiet`): disclosure rows and small actions.
    Quiet,
}

type PressHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// A text button. Build it per frame; the focus handle belongs to the view that owns the button.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    enabled: bool,
    focus: Option<FocusHandle>,
    min_width: f32,
    content: Option<AnyElement>,
    on_press: Option<PressHandler>,
    tooltip: Option<SharedString>,
    accessible_name: Option<SharedString>,
    help: Option<SharedString>,
    shortcut: Option<SharedString>,
    expanded: Option<bool>,
    compact: bool,
    /// The label's access key (`Button::marked`).
    marked: Option<Marked>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind: ButtonKind::Secondary,
            enabled: true,
            focus: None,
            min_width: 0.,
            content: None,
            on_press: None,
            tooltip: None,
            accessible_name: None,
            help: None,
            shortcut: None,
            expanded: None,
            compact: false,
            marked: None,
        }
    }

    /// A button whose label carries an access-key marker ("_Add…", C#'s `AccessText`): Alt plus the key presses it,
    /// the letter is underlined while Alt is held, and the name is the plain text. Only for fixed texts: an
    /// underscore in text that comes from the user must stay one (`new`).
    pub fn marked(id: impl Into<ElementId>, label: &str) -> Self {
        let marked = Marked::parse(label);
        let mut button = Self::new(id, marked.text.clone());
        button.marked = Some(marked).filter(|marked| marked.key().is_some());
        button
    }

    /// The small button of an inline strip: 22 px high, 8 px padding, 12 px text.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// The button's focus handle (its tab stop follows `enabled`).
    pub fn focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }

    /// Replaces the label with other content (the accessible name stays the label).
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// The accessible name when it differs from the label ("Add Jane Doe" for "Add").
    pub fn accessible_name(mut self, name: impl Into<SharedString>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    /// The help text a screen reader reads after the name (C#: `AutomationProperties.HelpText`, a command's
    /// description).
    pub fn help(mut self, text: impl Into<SharedString>) -> Self {
        self.help = Some(text.into());
        self
    }

    /// The keyboard shortcut a screen reader announces ("Ctrl+Enter"); it does not bind the key.
    pub fn shortcut(mut self, text: impl Into<SharedString>) -> Self {
        self.shortcut = Some(text.into());
        self
    }

    /// A disclosure button ("Details"): whether what it shows is open.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Box::new(handler));
        self
    }
}

struct Look {
    bg: Hsla,
    hover: Hsla,
    pressed: Hsla,
    fg: Hsla,
    border: Option<Hsla>,
    semibold: bool,
}

fn look(kind: ButtonKind, enabled: bool, palette: &Palette) -> Look {
    let transparent = gpui::transparent_black();
    match (kind, enabled) {
        (ButtonKind::Primary, true) => Look {
            bg: palette.accent,
            hover: palette.accent_hover,
            pressed: palette.accent_pressed,
            fg: palette.accent_text,
            border: None,
            semibold: true,
        },
        (ButtonKind::Primary, false) => Look {
            bg: palette.panel_alt_bg,
            hover: palette.panel_alt_bg,
            pressed: palette.panel_alt_bg,
            fg: palette.text_disabled,
            border: None,
            semibold: false,
        },
        (ButtonKind::Quiet, true) => Look {
            bg: transparent,
            hover: palette.row_hover,
            pressed: palette.row_selected_inactive,
            fg: palette.text,
            border: None,
            semibold: false,
        },
        (ButtonKind::Quiet, false) => Look {
            bg: transparent,
            hover: transparent,
            pressed: transparent,
            fg: palette.text_disabled,
            border: None,
            semibold: false,
        },
        (kind, true) => Look {
            bg: palette.raised_bg,
            hover: if kind == ButtonKind::Danger { palette.danger_soft } else { palette.row_hover },
            pressed: palette.row_selected_inactive,
            fg: if kind == ButtonKind::Danger { palette.danger } else { palette.text },
            border: Some(palette.popup_line),
            semibold: false,
        },
        (_, false) => Look {
            bg: transparent,
            hover: transparent,
            pressed: transparent,
            fg: palette.text_disabled,
            border: Some(palette.line),
            semibold: false,
        },
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let look = look(self.kind, self.enabled, &palette);
        let enabled = self.enabled;
        let focus = self.focus.map(|focus| focus.tab_stop(enabled));
        let ring = focus.as_ref().is_some_and(|focus| ring_visible(focus, window, cx));
        let on_press: Option<std::rc::Rc<PressHandler>> = self.on_press.map(std::rc::Rc::new);
        let help = match &self.marked {
            Some(marked) => access_keys::help_with(self.help.as_ref(), marked),
            None => self.help.clone(),
        };
        if let (Some(marked), true, Some(handler)) = (&self.marked, enabled, &on_press)
            && let Some(key) = marked.key()
        {
            let handler = handler.clone();
            AccessKeys::register(cx, key, focus.as_ref(), std::rc::Rc::new(move |window, cx| handler(window, cx)));
        }
        let mut a11y = A11y::button(self.accessible_name.clone().unwrap_or_else(|| self.label.clone()))
            .disabled(!enabled)
            .help(help.unwrap_or_default());
        if let Some(shortcut) = self.shortcut.clone() {
            a11y = a11y.shortcut(shortcut);
        }
        if let Some(expanded) = self.expanded {
            a11y = a11y.expanded(expanded);
        }
        let mut button = div()
            .id(self.id)
            .key_context("SgButton")
            .a11y(a11y)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .h(px(if self.compact { 22. } else { 28. }))
            .min_w(px(self.min_width))
            .px(px(if self.compact { 8. } else { 12. }))
            .rounded(px(6.))
            .bg(look.bg)
            .text_color(look.fg)
            .text_size(px(if self.compact { 12. } else { 13. }))
            .when(look.semibold, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
            .when_some(look.border, |d, border| d.border_1().border_color(border))
            .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(look.hover)).active(move |s| s.bg(look.pressed)));
        if let Some(focus) = &focus {
            button = button.track_focus(focus);
        }
        if let Some(text) = self.tooltip {
            button = button.tooltip(tip(text));
        }
        if enabled && let Some(handler) = on_press {
            let on_click = handler.clone();
            let click_focus = focus.clone();
            button = button.on_click(move |_, window, cx| {
                // A click moves focus to the button (as in Avalonia), then presses it.
                if let Some(focus) = &click_focus {
                    window.focus(focus, cx);
                }
                on_click(window, cx)
            });
            let on_key = handler;
            button = button.on_action(move |_: &Press, window, cx| on_key(window, cx));
        }
        button
            .when(ring, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(-3.))
                        .left(px(-3.))
                        .right(px(-3.))
                        .bottom(px(-3.))
                        .rounded(px(8.))
                        .border(px(1.5))
                        .border_color(palette.focus_ring)
                        .child(crate::kit::probe("button:focus-ring")),
                )
                .child(crate::kit::reveal())
            })
            .child(match self.content {
                Some(content) => content,
                None => match &self.marked {
                    Some(marked) => div().flex_none().child(marked.element(access_keys::shown(window))),
                    None => div().flex_none().child(self.label),
                }
                .into_any_element(),
            })
    }
}

/// A square quiet button for one icon (`Button.icon`): 28 px by default, 22 px `small`. Always has a tooltip, which is
/// also its accessible name.
#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    id: impl Into<ElementId>,
    path: &'static str,
    tooltip: impl Into<SharedString>,
    small: bool,
    enabled: bool,
    focus: Option<&FocusHandle>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let palette = *Palette::get(cx);
    let tooltip: SharedString = tooltip.into();
    let size = if small { 22. } else { 28. };
    let focus = focus.map(|focus| focus.clone().tab_stop(enabled));
    let ring = focus.as_ref().is_some_and(|focus| ring_visible(focus, window, cx));
    let on_press = std::rc::Rc::new(on_press);
    let (fg, hover_bg, hover_fg) = if enabled {
        (palette.text_muted, palette.row_hover, palette.text)
    } else {
        (palette.text_disabled, gpui::transparent_black(), palette.text_disabled)
    };
    let mut button = div()
        .id(id)
        .key_context("SgButton")
        .a11y(A11y::button(tooltip.clone()).disabled(!enabled))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(size))
        .rounded(px(if small { 4. } else { 6. }))
        .group("icon-button")
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| s.bg(hover_bg)).active(move |s| s.bg(palette.row_selected_inactive))
        })
        .tooltip(tip(tooltip));
    if let Some(focus) = &focus {
        button = button.track_focus(focus);
    }
    if enabled {
        let on_click = on_press.clone();
        let click_focus = focus.clone();
        button = button.on_click(move |_, window, cx| {
            if let Some(focus) = &click_focus {
                window.focus(focus, cx);
            }
            on_click(window, cx)
        });
        button = button.on_action(move |_: &Press, window, cx| on_press(window, cx));
    }
    button
        .when(ring, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(-3.))
                    .left(px(-3.))
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .rounded(px(8.))
                    .border(px(1.5))
                    .border_color(palette.focus_ring),
            )
            .child(crate::kit::reveal())
        })
        .child(icon(path, 15., fg).group_hover("icon-button", move |s| s.text_color(hover_fg)))
}
