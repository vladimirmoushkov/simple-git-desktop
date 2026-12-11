//! Access keys: the underlined letter of a button or check box that Alt plus that letter presses. Port of
//! `Input/AccessKeys.cs` and Avalonia's `AccessText`: a label written `"_Add existing…"` shows "Add existing…" with the
//! A underlined while Alt is held (not on macOS, where Avalonia has none either), Alt+A presses the button, and the
//! accessible name is the plain text. `"__"` is a literal underscore.
//!
//! GPUI has no access-key concept and its UI Automation mapping has no AcceleratorKey, so the keys are ours:
//! - A control that has one registers it while it renders (`register`); the window clears the list at the start of
//!   each frame (`begin_frame`), so it holds what the latest frame drew.
//! - The window's key handler asks `activate` for Alt plus a letter. While a dialog is open only the controls inside
//!   its surface answer, and with none open only the controls outside any dialog (C#: the dialog layer is its own
//!   access-key scope, and nothing behind a dialog reacts).
//! - The help text of a control with an access key ends with "(Alt+A)", where C# set the accelerator key.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, FocusHandle, Global, IntoElement, Keystroke, ParentElement as _, SharedString, Styled as _,
    Window, div,
};

/// A label split at its access-key marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marked {
    /// The text without the marker ("Add existing…").
    pub text: SharedString,
    /// The access key as typed ("A"), and the byte index of it in `text`.
    key: Option<(char, usize)>,
}

impl Marked {
    /// "C_lone…" → "Clone…" with the key L. The first single `_` marks the key; `__` is an underscore.
    pub fn parse(marked: &str) -> Marked {
        let mut text = String::with_capacity(marked.len());
        let mut key = None;
        let mut chars = marked.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '_' {
                text.push(c);
                continue;
            }
            match chars.peek().copied() {
                Some('_') => {
                    chars.next();
                    text.push('_');
                }
                Some(next) => {
                    chars.next();
                    if key.is_none() {
                        key = Some((next, text.len()));
                    }
                    text.push(next);
                }
                None => {}
            }
        }
        Marked { text: text.into(), key }
    }

    /// The access key, upper case ("A").
    pub fn key(&self) -> Option<char> {
        self.key.map(|(key, _)| key.to_uppercase().next().unwrap_or(key))
    }

    /// "Alt+A", for the help text.
    pub fn shortcut(&self) -> Option<String> {
        self.key().map(|key| format!("Alt+{key}"))
    }

    /// The label as drawn: the key underlined while Alt is held.
    pub fn element(&self, show: bool) -> AnyElement {
        let Some((key, at)) = self.key.filter(|_| show && enabled_here()) else {
            return self.text.clone().into_any_element();
        };
        let (before, rest) = self.text.split_at(at);
        let after = &rest[key.len_utf8()..];
        div()
            .flex()
            .flex_row()
            .child(before.to_string())
            .child(div().underline().child(key.to_string()))
            .child(after.to_string())
            .into_any_element()
    }
}

/// Access keys work where Avalonia has them: not on macOS.
pub fn enabled_here() -> bool {
    !cfg!(target_os = "macos")
}

/// Whether Alt is held (the access keys show).
pub fn shown(window: &Window) -> bool {
    enabled_here() && window.modifiers().alt
}

/// `help` with the access key's shortcut at its end ("Edit the profile (Alt+E)").
pub fn help_with(help: Option<&SharedString>, marked: &Marked) -> Option<SharedString> {
    let shortcut = marked.shortcut().filter(|_| enabled_here());
    match (help.filter(|help| !help.is_empty()), shortcut) {
        (Some(help), Some(shortcut)) => Some(format!("{help} ({shortcut})").into()),
        (None, Some(shortcut)) => Some(format!("({shortcut})").into()),
        (help, None) => help.cloned(),
    }
}

type Activate = Rc<dyn Fn(&mut Window, &mut App)>;

struct Entry {
    key: char,
    focus: Option<FocusHandle>,
    activate: Activate,
}

/// The access keys of the latest frame (a global).
#[derive(Clone, Default)]
pub struct AccessKeys(Rc<RefCell<Vec<Entry>>>);

impl Global for AccessKeys {}

impl AccessKeys {
    /// The window's render, first: forgets the previous frame's keys.
    pub fn begin_frame(cx: &mut App) {
        cx.default_global::<AccessKeys>().0.borrow_mut().clear();
    }

    /// A control draws itself with an access key it can act on now. `focus` is its focus handle, which says whether it
    /// is inside a dialog.
    pub fn register(cx: &mut App, key: char, focus: Option<&FocusHandle>, activate: Activate) {
        if !enabled_here() {
            return;
        }
        let key = key.to_uppercase().next().unwrap_or(key);
        cx.default_global::<AccessKeys>().0.borrow_mut().push(Entry { key, focus: focus.cloned(), activate });
    }

    /// Alt plus a letter: presses the control that has that key in the scope the keyboard is in. `dialog` is the open
    /// dialog's surface, or `None` with no dialog. False when nothing has the key.
    pub fn activate(keystroke: &Keystroke, dialog: Option<&FocusHandle>, window: &mut Window, cx: &mut App) -> bool {
        let modifiers = &keystroke.modifiers;
        if !enabled_here() || !modifiers.alt || modifiers.control || modifiers.platform {
            return false;
        }
        let mut letters = keystroke.key.chars();
        let (Some(key), None) = (letters.next(), letters.next()) else { return false };
        let key = key.to_uppercase().next().unwrap_or(key);
        let target = {
            let entries = cx.default_global::<AccessKeys>().0.clone();
            let entries = entries.borrow();
            entries
                .iter()
                .find(|entry| {
                    entry.key == key
                        && match (dialog, &entry.focus) {
                            (Some(surface), Some(focus)) => surface.contains(focus, window),
                            // A control without a focus handle while a dialog is open is taken to be the dialog's:
                            // the window behind it draws its buttons with handles.
                            (Some(_), None) => true,
                            (None, _) => true,
                        }
                })
                .map(|entry| entry.activate.clone())
        };
        match target {
            Some(activate) => {
                activate(window, cx);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_names_the_key_and_leaves_the_text_plain() {
        let marked = Marked::parse("_Add existing…");
        assert_eq!((marked.text.as_ref(), marked.key()), ("Add existing…", Some('A')));
        let marked = Marked::parse("C_lone…");
        assert_eq!((marked.text.as_ref(), marked.key()), ("Clone…", Some('L')));
        assert_eq!(marked.shortcut().as_deref(), Some("Alt+L"));
        let marked = Marked::parse("Chec_k connection");
        assert_eq!((marked.text.as_ref(), marked.key()), ("Check connection", Some('K')));
    }

    #[test]
    fn a_double_underscore_is_an_underscore_and_no_marker_is_no_key() {
        let marked = Marked::parse("snake__case");
        assert_eq!((marked.text.as_ref(), marked.key()), ("snake_case", None));
        let marked = Marked::parse("Cancel");
        assert_eq!((marked.text.as_ref(), marked.key()), ("Cancel", None));
        let marked = Marked::parse("a__b _c");
        assert_eq!((marked.text.as_ref(), marked.key()), ("a_b c", Some('C')));
    }

    #[test]
    fn the_shortcut_is_added_to_the_help_text() {
        let marked = Marked::parse("_Edit…");
        let help: SharedString = "Edit the selected profile".into();
        if enabled_here() {
            assert_eq!(help_with(Some(&help), &marked).as_deref(), Some("Edit the selected profile (Alt+E)"));
            assert_eq!(help_with(None, &marked).as_deref(), Some("(Alt+E)"));
        }
        assert_eq!(help_with(Some(&help), &Marked::parse("Edit")).as_deref(), Some("Edit the selected profile"));
    }
}
