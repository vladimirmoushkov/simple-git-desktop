//! The lines of an attributes file. Git reads a line completely or not at all: one bad name takes the others with it.
//! `tests/native_patterns.rs` holds every form of line against `git check-attr`.

use crate::native_patch::attributes::Setting;
use crate::path_rule::{Asked, PathRule};
use std::collections::HashMap;

/// A line of this length or longer is left out by Git (with a warning).
const TOO_LONG: usize = 2048;
const MACRO: &[u8] = b"[attr]";

/// What a line says, in its order; `Setting::Unspecified` is `!name`.
type States = Vec<(String, Setting)>;

/// The lines of one file that say something.
#[derive(Debug, Default)]
pub(crate) struct AttributeLines {
    paths: Vec<(PathRule, States)>,
    macros: HashMap<String, States>,
}

impl AttributeLines {
    /// `macros`: whether the file may define them (that of a folder below the top may not).
    pub(crate) fn read(bytes: &[u8], macros: bool, fold: bool) -> AttributeLines {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let mut lines = AttributeLines::default();
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            // (a CR that belongs to the line end does not count towards the length)
            let line = line.strip_suffix(b"\r\n").or_else(|| line.strip_suffix(b"\n")).unwrap_or(line);
            match read_line(line) {
                Some((Subject::Paths(pattern), states)) => lines.paths.push((PathRule::new(&pattern, fold), states)),
                // (the last definition of a macro counts, also for the lines above it)
                Some((Subject::Macro(name), states)) if macros => drop(lines.macros.insert(name, states)),
                _ => {}
            }
        }
        lines
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.macros.is_empty()
    }

    /// What the lines for a path say, the last line first: it counts most.
    pub(crate) fn matching<'a>(&'a self, asked: &'a Asked<'a>) -> impl Iterator<Item = &'a [(String, Setting)]> {
        self.paths.iter().rev().filter(|(rule, _)| rule.matches(asked)).map(|(_, states)| states.as_slice())
    }

    /// Every setting that a line of the file, for paths or for a macro, gives `name`. Which paths it is for is not asked.
    pub(crate) fn given<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Setting> {
        let states = self.paths.iter().map(|(_, states)| states).chain(self.macros.values()).flatten();
        states.filter(move |(said, _)| said == name).map(|(_, value)| value)
    }

    /// Whether [`AttributeLines::given`] has this setting.
    pub(crate) fn can_give(&self, name: &str, setting: &Setting) -> bool {
        self.given(name).any(|value| value == setting)
    }

    /// What the macro `name` stands for, where this file defines it.
    pub(crate) fn meaning(&self, name: &str) -> Option<&[(String, Setting)]> {
        self.macros.get(name).map(Vec::as_slice)
    }
}

enum Subject {
    Paths(Vec<u8>),
    /// `[attr]name`
    Macro(String),
}

fn is_blank(byte: &u8) -> bool {
    // (a line feed can stand inside quotes, as `\n`)
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// The first word, and what follows it.
fn word(text: &[u8]) -> (&[u8], &[u8]) {
    text.split_at(text.iter().position(is_blank).unwrap_or(text.len()))
}

fn without_blanks(text: &[u8]) -> &[u8] {
    &text[text.iter().position(|byte| !is_blank(byte)).unwrap_or(text.len())..]
}

/// None for a line that says nothing: a blank one, a comment, one Git warns about.
fn read_line(line: &[u8]) -> Option<(Subject, States)> {
    let text = without_blanks(line);
    if line.len() >= TOO_LONG || text.is_empty() || text.starts_with(b"#") {
        return None;
    }
    // (a quoted text that breaks a rule of quoting is a word like any other, its quotes included)
    let (pattern, rest) = in_quotes(text).unwrap_or_else(|| {
        let (word, rest) = word(text);
        (word.to_vec(), rest)
    });
    // (`[attr]` alone, with a blank after it, is a bracket: the names `a`, `t` and `r`)
    if let Some(name) = pattern.strip_prefix(MACRO).filter(|name| !name.is_empty()) {
        // (in quotes blanks can stand before the name, and what follows it does not count)
        let name = word(without_blanks(name)).0;
        return Some((Subject::Macro(attribute_name(name)?), states(rest)?));
    }
    if pattern.starts_with(b"!") {
        return None;
    }
    Some((Subject::Paths(pattern), states(rest)?))
}

/// The text of a word in double quotes, as Git writes unusual paths, and what follows the closing quote. None when it is
/// not one.
fn in_quotes(text: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut rest = text.strip_prefix(b"\"")?;
    let mut plain = Vec::new();
    loop {
        let (byte, after) = rest.split_first()?;
        rest = after;
        match byte {
            b'"' => {
                // (Git's pattern ends at a NUL, which only `\000` can put there)
                let end = plain.iter().position(|byte| *byte == 0).unwrap_or(plain.len());
                plain.truncate(end);
                return Some((plain, rest));
            }
            b'\\' => {
                let (escaped, after) = rest.split_first()?;
                let digits = rest.get(..3).filter(|digits| digits.iter().all(|digit| matches!(digit, b'0'..=b'7')));
                if let Some(digits) = digits {
                    let value = digits.iter().fold(0u16, |value, digit| value * 8 + u16::from(digit - b'0'));
                    plain.push(u8::try_from(value).ok()?);
                    rest = &rest[3..];
                    continue;
                }
                rest = after;
                plain.push(match escaped {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => b'\r',
                    b'"' | b'\\' => *escaped,
                    _ => return None,
                });
            }
            _ => plain.push(*byte),
        }
    }
}

/// `builtin_` is Git's own namespace, which no file may use.
fn attribute_name(name: &[u8]) -> Option<String> {
    let allowed = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_');
    if name.is_empty() || name.starts_with(b"-") || name.starts_with(b"builtin_") || !name.iter().all(allowed) {
        return None;
    }
    String::from_utf8(name.to_vec()).ok()
}

fn states(text: &[u8]) -> Option<States> {
    text.split(is_blank).filter(|word| !word.is_empty()).map(state).collect()
}

fn state(word: &[u8]) -> Option<(String, Setting)> {
    let (name, value) = match word.iter().position(|byte| *byte == b'=') {
        Some(equals) => (&word[..equals], Some(&word[equals + 1..])),
        None => (word, None),
    };
    // (Git takes no notice of the value in `-name=value`)
    let (name, setting) = match (name.split_first(), value) {
        (Some((b'-', name)), _) => (name, Setting::Unset),
        (Some((b'!', name)), _) => (name, Setting::Unspecified),
        (_, None) => (name, Setting::Set),
        (_, Some(value)) => (name, Setting::Value(String::from_utf8_lossy(value).into_owned())),
    };
    Some((attribute_name(name)?, setting))
}
