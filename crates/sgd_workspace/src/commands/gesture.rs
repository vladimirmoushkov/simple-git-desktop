//! Port of `Commands/Gesture.cs`.
//!
//! A keyboard gesture defined once for every OS, e.g. `Primary+Shift+F` -> "Ctrl+Shift+F" on Windows and Linux,
//! "⇧⌘F" on macOS. The key is an Avalonia `Key` name (F5, F, D1, OemComma, Enter, ...), as in C#, so the portable
//! syntax of the registrations is unchanged. Additions for GPUI: `Gesture::keystroke` gives the GPUI keystroke
//! string for an OS ("ctrl-shift-f", "cmd-1"; parseable by `gpui::Keystroke::parse_with_os`) and
//! `Chord::from_keystroke` turns a key press into the chord the registry compares.

use std::fmt;

use gpui::Keystroke;

use crate::platform::OsFamily;

/// Modifier keys of a portable gesture. `PRIMARY` is Ctrl on Windows and Linux and Cmd on macOS; `CONTROL` is the
/// physical Control key on every OS (rarely needed). C#: `GestureModifiers` (flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GestureModifiers(u8);

impl GestureModifiers {
    pub const NONE: Self = Self(0);
    pub const PRIMARY: Self = Self(1);
    pub const SHIFT: Self = Self(2);
    pub const ALT: Self = Self(4);
    pub const CONTROL: Self = Self(8);

    pub fn has(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }
}

impl std::ops::BitOr for GestureModifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for GestureModifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// The same physical chord on one OS, for duplicate detection and for matching key presses. `key` is the GPUI key
/// name ("f5", "1", "f", ",").
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: String,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Chord {
    /// The chord of a key press. The Windows, Linux and Super key (`modifiers.platform` off macOS) is `meta`, which
    /// no gesture uses off macOS, so it never matches there (as in C#, where `Meta` is the Windows key).
    pub fn from_keystroke(keystroke: &Keystroke) -> Chord {
        Chord {
            key: keystroke.key.clone(),
            ctrl: keystroke.modifiers.control,
            meta: keystroke.modifiers.platform,
            shift: keystroke.modifiers.shift,
            alt: keystroke.modifiers.alt,
        }
    }
}

/// A gesture error: an empty gesture or an unknown modifier. C#: `FormatException`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GestureFormatError(pub String);

impl fmt::Display for GestureFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GestureFormatError {}

/// C#: `Gesture(string Key, GestureModifiers Modifiers)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Gesture {
    /// An Avalonia `Key` name: `F5`, `F`, `D1`, `OemComma`, `Enter`, ...
    pub key: String,
    pub modifiers: GestureModifiers,
}

impl Gesture {
    /// Parses "Primary+Shift+F", "Shift+F7", "F5". Modifier names: Primary (or Mod), Shift, Alt (or Option),
    /// Control (or Ctrl).
    /// A bad gesture is an `Err` (C#: `FormatException`).
    pub fn parse(text: &str) -> Result<Gesture, GestureFormatError> {
        let parts: Vec<&str> = text.split('+').map(str::trim).filter(|part| !part.is_empty()).collect();
        let Some((key, modifier_parts)) = parts.split_last() else {
            return Err(GestureFormatError("Empty gesture.".into()));
        };
        let mut modifiers = GestureModifiers::NONE;
        for part in modifier_parts {
            modifiers |= match part.to_lowercase().as_str() {
                "primary" | "mod" => GestureModifiers::PRIMARY,
                "shift" => GestureModifiers::SHIFT,
                "alt" | "option" => GestureModifiers::ALT,
                "control" | "ctrl" => GestureModifiers::CONTROL,
                _ => return Err(GestureFormatError(format!("Unknown modifier '{part}' in '{text}'."))),
            };
        }
        Ok(Gesture { key: normalize_key(key), modifiers })
    }

    /// For the registrations' literals, which are checked by tests.
    ///
    /// # Panics
    /// When the text is not a gesture.
    pub fn of(text: &str) -> Gesture {
        Self::parse(text).unwrap_or_else(|error| panic!("{error}"))
    }

    /// The same physical chord on this OS (Primary = Ctrl except on macOS).
    pub fn chord(&self, os: OsFamily) -> Chord {
        let primary = self.modifiers.has(GestureModifiers::PRIMARY);
        let control = self.modifiers.has(GestureModifiers::CONTROL);
        let shift = self.modifiers.has(GestureModifiers::SHIFT);
        let alt = self.modifiers.has(GestureModifiers::ALT);
        let key = gpui_key(&self.key);
        if os == OsFamily::MacOs {
            Chord { key, ctrl: control, meta: primary, shift, alt }
        } else {
            Chord { key, ctrl: primary || control, meta: false, shift, alt }
        }
    }

    /// The GPUI keystroke for this OS: "ctrl-shift-f" on Windows and Linux, "shift-cmd-f" on macOS. Modifiers come in
    /// GPUI's order (ctrl, alt, shift, cmd). Parse it with `gpui::Keystroke::parse_with_os`.
    pub fn keystroke(&self, os: OsFamily) -> String {
        let chord = self.chord(os);
        let mut text = String::new();
        for (on, name) in [(chord.ctrl, "ctrl"), (chord.alt, "alt"), (chord.shift, "shift"), (chord.meta, "cmd")] {
            if on {
                text.push_str(name);
                text.push('-');
            }
        }
        text.push_str(&chord.key);
        text
    }

    /// Display text: "Ctrl+Shift+F" on Windows and Linux, "⇧⌘F" on macOS.
    pub fn format(&self, os: OsFamily) -> String {
        let key = key_text(&self.key, os);
        let has = |flag| self.modifiers.has(flag);
        if os == OsFamily::MacOs {
            let mut text = String::new();
            if has(GestureModifiers::CONTROL) {
                text.push('⌃');
            }
            if has(GestureModifiers::ALT) {
                text.push('⌥');
            }
            if has(GestureModifiers::SHIFT) {
                text.push('⇧');
            }
            if has(GestureModifiers::PRIMARY) {
                text.push('⌘');
            }
            text.push_str(&key);
            return text;
        }
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if has(GestureModifiers::PRIMARY) || has(GestureModifiers::CONTROL) {
            parts.push("Ctrl".into());
        }
        if has(GestureModifiers::SHIFT) {
            parts.push("Shift".into());
        }
        if has(GestureModifiers::ALT) {
            parts.push("Alt".into());
        }
        parts.push(key);
        parts.join("+")
    }
}

impl fmt::Display for Gesture {
    /// C#: `ToString` is the Windows form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(OsFamily::Windows))
    }
}

fn normalize_key(key: &str) -> String {
    match key {
        "," => "OemComma".into(),
        "." => "OemPeriod".into(),
        "/" => "OemQuestion".into(),
        "=" | "+" => "OemPlus".into(),
        "-" => "OemMinus".into(),
        _ if key.chars().count() == 1 && key.chars().all(|c| c.is_ascii_digit()) => format!("D{key}"),
        _ if key.chars().count() == 1 => key.to_uppercase(),
        _ => key.to_string(),
    }
}

fn key_text(key: &str, os: OsFamily) -> String {
    let mac = os == OsFamily::MacOs;
    match key {
        "OemComma" => ",".into(),
        "OemPeriod" => ".".into(),
        "OemQuestion" => "/".into(),
        "OemPlus" => "+".into(),
        "OemMinus" => "-".into(),
        "Enter" | "Return" => if mac { "↩" } else { "Enter" }.into(),
        "Back" => if mac { "⌫" } else { "Backspace" }.into(),
        "Delete" => if mac { "⌦" } else { "Delete" }.into(),
        "Escape" => if mac { "⎋" } else { "Esc" }.into(),
        "Up" => "↑".into(),
        "Down" => "↓".into(),
        "Left" => "←".into(),
        "Right" => "→".into(),
        _ if key.len() == 2 && key.starts_with('D') && key.as_bytes()[1].is_ascii_digit() => key[1..].to_string(),
        _ => key.to_string(),
    }
}

/// The GPUI name of an Avalonia key name: "F5" -> "f5", "D1" -> "1", "OemComma" -> ",", "Back" -> "backspace".
fn gpui_key(key: &str) -> String {
    match key {
        "OemComma" => ",".into(),
        "OemPeriod" => ".".into(),
        "OemQuestion" => "/".into(),
        "OemPlus" => "=".into(),
        "OemMinus" => "-".into(),
        "Enter" | "Return" => "enter".into(),
        "Back" => "backspace".into(),
        _ if key.len() == 2 && key.starts_with('D') && key.as_bytes()[1].is_ascii_digit() => key[1..].to_string(),
        _ => key.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: CommandRegistryTests.Gestures_use_Ctrl_on_Windows_and_Linux_and_Cmd_on_macOS (the gesture half; the registry
    // half is in command_registry.rs).
    #[test]
    fn gestures_use_ctrl_on_windows_and_linux_and_cmd_on_macos() {
        let shift_f = Gesture::of("Primary+Shift+F");
        assert_eq!(shift_f.format(OsFamily::Windows), "Ctrl+Shift+F");
        assert_eq!(shift_f.format(OsFamily::Linux), "Ctrl+Shift+F");
        assert_eq!(shift_f.format(OsFamily::MacOs), "⇧⌘F");
        assert_eq!(Gesture::of("Primary+OemComma").format(OsFamily::Windows), "Ctrl+,");
        assert_eq!(Gesture::of("F5").format(OsFamily::MacOs), "F5");
        assert_eq!(shift_f.to_string(), "Ctrl+Shift+F");
    }

    #[test]
    fn the_portable_syntax_parses_keys_and_modifier_names() {
        assert_eq!(Gesture::of("Primary+1"), Gesture { key: "D1".into(), modifiers: GestureModifiers::PRIMARY });
        assert_eq!(Gesture::of("Ctrl+,"), Gesture::of("Control+OemComma"));
        assert_eq!(Gesture::of("Mod+f"), Gesture::of("Primary+F"));
        assert_eq!(Gesture::of("Option+Shift+F7").modifiers, GestureModifiers::ALT | GestureModifiers::SHIFT);
        assert_eq!(Gesture::of("Primary+1").format(OsFamily::MacOs), "⌘1");
        assert_eq!(Gesture::of("Primary+Enter").format(OsFamily::MacOs), "⌘↩");
        assert_eq!(Gesture::of("Primary+Enter").format(OsFamily::Linux), "Ctrl+Enter");
        assert_eq!(Gesture::of("Escape").format(OsFamily::Windows), "Esc");
        assert!(Gesture::parse("").is_err());
        assert!(Gesture::parse("Hyper+F").unwrap_err().0.contains("Unknown modifier 'Hyper'"));
    }

    #[test]
    fn primary_is_ctrl_except_on_macos_and_control_is_ctrl_everywhere() {
        let primary = Gesture::of("Primary+Shift+F");
        let control = Gesture::of("Control+Shift+F");
        assert_eq!(primary.chord(OsFamily::Windows), control.chord(OsFamily::Windows));
        assert_ne!(primary.chord(OsFamily::MacOs), control.chord(OsFamily::MacOs));
        let mac = primary.chord(OsFamily::MacOs);
        assert_eq!((mac.ctrl, mac.meta, mac.shift, mac.alt), (false, true, true, false));
    }

    // The GPUI form: parseable by Keystroke::parse_with_os, and the same chord comes back from the keystroke.
    #[test]
    fn keystrokes_are_gpui_strings_that_parse_to_the_same_chord() {
        use gpui::OperatingSystem;
        let cases = [
            ("Primary+1", "ctrl-1", "cmd-1"),
            ("Primary+Shift+F", "ctrl-shift-f", "shift-cmd-f"),
            ("F5", "f5", "f5"),
            ("Shift+F7", "shift-f7", "shift-f7"),
            ("Primary+OemComma", "ctrl-,", "cmd-,"),
            ("Primary+Enter", "ctrl-enter", "cmd-enter"),
            ("Control+Alt+Delete", "ctrl-alt-delete", "ctrl-alt-delete"),
        ];
        for (portable, other, mac) in cases {
            let gesture = Gesture::of(portable);
            for (os, gpui_os, expected) in [
                (OsFamily::Windows, OperatingSystem::Windows, other),
                (OsFamily::Linux, OperatingSystem::Linux, other),
                (OsFamily::MacOs, OperatingSystem::Mac, mac),
            ] {
                assert_eq!(gesture.keystroke(os), expected, "{portable} on {os:?}");
                let parsed = Keystroke::parse_with_os(expected, gpui_os).unwrap();
                assert_eq!(Chord::from_keystroke(&parsed), gesture.chord(os), "{portable} on {os:?}");
            }
        }
    }
}
