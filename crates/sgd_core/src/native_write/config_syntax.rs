//! A configuration file as a list of pieces, and the edits of single settings.
//!
//! The syntax is that of git-config(1); where the manual is silent, `artifacts/nogit/design/behaviour-config.md` has what
//! Git 2.56.1 does, and `tests/native_config_generated.rs` compares both programs over files made at random.
//!
//! A [`Document`] is read whole before anything is changed: every comment, header and setting is one [`Piece`] with its
//! place in the text, and between two pieces there is nothing but blanks and line ends. An edit cuts whole pieces out
//! or puts a line between two of them, so every byte that is not part of the change stays. A text that cannot be read to
//! its end is not edited at all.

use crate::process::git_error;
use std::fmt;

/// The mark that some editors put before UTF-8 text.
const MARK: char = '\u{feff}';

/// The line of a text that is no configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BadLine(usize);

impl fmt::Display for BadLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad config line {}", self.0)
    }
}

/// The name of a setting as somebody asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Key<'a> {
    section: &'a str,
    subsection: Option<&'a str>,
    variable: &'a str,
}

impl<'a> Key<'a> {
    /// `section.variable` or `section.any thing.variable`. The error is worded as Git words it.
    pub(super) fn parse(given: &'a str) -> anyhow::Result<Key<'a>> {
        let Some((section, rest)) = given.split_once('.').filter(|(section, _)| !section.is_empty()) else {
            return Err(git_error(format!("error: key does not contain a section: {given}"), 2));
        };
        let (subsection, variable) = match rest.rsplit_once('.') {
            Some((subsection, variable)) => (Some(subsection), variable),
            None => (None, rest),
        };
        if variable.is_empty() {
            return Err(git_error(format!("error: key does not contain variable name: {given}"), 2));
        }
        if !section.bytes().all(of_a_name) || !variable.bytes().all(of_a_name) || !starts_a_setting(variable) {
            return Err(git_error(format!("error: invalid key: {given}"), 1));
        }
        if given.contains('\n') {
            return Err(git_error(format!("error: invalid key (newline): {given}"), 1));
        }
        Ok(Key { section, subsection, variable })
    }

    /// What a [`Setting`](What::Setting) of this key is called: only a subsection keeps its capitals.
    fn name(&self) -> String {
        format!("{}.{}", self.section_name(), self.variable.to_ascii_lowercase())
    }

    fn section_name(&self) -> String {
        let section = self.section.to_ascii_lowercase();
        match self.subsection {
            Some(subsection) => format!("{section}.{subsection}"),
            None => section,
        }
    }

    /// The header line of a new section for this key.
    fn header(&self) -> String {
        match self.subsection {
            Some(subsection) => {
                format!("[{} \"{}\"]\n", self.section, subsection.replace('\\', "\\\\").replace('"', "\\\""))
            }
            None => format!("[{}]\n", self.section),
        }
    }

    /// The line that gives this key `value`.
    fn line(&self, value: &str) -> String {
        let bare = !value.starts_with(' ') && !value.ends_with(' ') && !value.contains(['#', ';', '\r']);
        let mut written = String::with_capacity(value.len());
        for c in value.chars() {
            match c {
                '\n' => written.push_str("\\n"),
                '\t' => written.push_str("\\t"),
                '"' | '\\' => written.extend(['\\', c]),
                _ => written.push(c),
            }
        }
        let quote = if bare { "" } else { "\"" };
        format!("\t{} = {quote}{written}{quote}\n", self.variable)
    }
}

/// More than one setting has the name that was to get a new value.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Several;

#[derive(Debug, PartialEq, Eq)]
enum What {
    Comment,
    /// `folded`: written without quotes (`[section.name]`), where capitals do not count at all.
    Header {
        section: String,
        folded: bool,
    },
    /// The value is None when there is no `=`.
    Setting {
        name: String,
        value: Option<String>,
    },
}

/// One comment, header or setting. A comment and a setting reach to the end of their (last) line, a comment behind a
/// value included; a header ends with its bracket.
#[derive(Debug)]
struct Piece {
    what: What,
    from: usize,
    to: usize,
}

impl Piece {
    fn is_header_of(&self, wanted: &str) -> bool {
        match &self.what {
            What::Header { section, folded: true } => section.eq_ignore_ascii_case(wanted),
            What::Header { section, folded: false } => section == wanted,
            _ => false,
        }
    }

    fn is_setting(&self, wanted: &str) -> bool {
        matches!(&self.what, What::Setting { name, .. } if name == wanted)
    }
}

pub(super) struct Document<'a> {
    text: &'a str,
    /// Where the text begins, behind a mark.
    begin: usize,
    pieces: Vec<Piece>,
}

impl<'a> Document<'a> {
    pub(super) fn read(text: &'a str) -> Result<Document<'a>, BadLine> {
        let begin = if text.starts_with(MARK) { MARK.len_utf8() } else { 0 };
        let mut pen = Pen { text, at: begin };
        let mut pieces = Vec::new();
        let mut section = String::new();
        loop {
            pen.skip(|c| is_blank(c) || c == '\n');
            let from = pen.at;
            let what = match pen.peek() {
                None => break,
                Some('#' | ';') => {
                    pen.skip(|c| c != '\n');
                    pen.line_end();
                    Some(What::Comment)
                }
                Some('[') => pen.header().inspect(|header| {
                    if let What::Header { section: name, .. } = header {
                        section.clone_from(name);
                    }
                }),
                Some(_) => pen.setting(&section),
            };
            let what = what.ok_or_else(|| BadLine(1 + text[..pen.at].matches('\n').count()))?;
            pieces.push(Piece { what, from, to: pen.at });
        }
        Ok(Document { text, begin, pieces })
    }

    fn places_of<'b>(&'b self, name: &'b str) -> impl Iterator<Item = usize> + 'b {
        self.pieces.iter().enumerate().filter(move |(_, piece)| piece.is_setting(name)).map(|(place, _)| place)
    }

    /// How many settings are called `name` (as [`Key::name`] has it).
    pub(super) fn count(&self, name: &str) -> usize {
        self.places_of(name).count()
    }

    /// The value that counts, the last one. One without `=` is empty, and one with a NUL ends there.
    pub(super) fn value(&self, key: &Key) -> Option<&str> {
        let What::Setting { value, .. } = &self.pieces[self.places_of(&key.name()).last()?].what else { return None };
        Some(value.as_deref().unwrap_or_default().split('\0').next().unwrap_or_default())
    }

    /// Every setting in order: its whole name, and its value (None without `=`).
    pub(super) fn settings(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.pieces.iter().filter_map(|piece| match &piece.what {
            What::Setting { name, value } => Some((name.as_str(), value.as_deref())),
            _ => None,
        })
    }

    /// The files that `include.path` and `includeIf.<condition>.path` name, as they are written.
    pub(super) fn includes(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|piece| match &piece.what {
            What::Setting { name, value }
                if name == "include.path" || (name.starts_with("includeif.") && name.ends_with(".path")) =>
            {
                value.as_deref()
            }
            _ => None,
        })
    }

    /// The text without the settings called `name`; None when there is none.
    ///
    /// A section goes with its last setting, and with it the empty sections of the same name beside it. It stays when
    /// there is a comment in it or straight before it, which may be about it, and when a section of the same name
    /// follows that has something left.
    pub(super) fn without(&self, name: &str) -> Option<String> {
        let (section, _) = name.rsplit_once('.')?;
        let mut edit = Edit::of(self.text);
        let mut from = 0;
        while let Some(place) = self.places_of(name).find(|place| *place >= from) {
            from = match self.emptied(place, name, section) {
                Some((first, end)) => {
                    // (what is cut includes the blank lines on both sides)
                    let begin = if first == 0 { self.begin } else { self.behind(first - 1) };
                    edit.replace(begin, self.pieces.get(end).map_or(self.text.len(), |next| next.from), "");
                    end
                }
                None => {
                    edit.replace(self.indent_of(place), self.pieces[place].to, "");
                    place + 1
                }
            };
        }
        (from > 0).then(|| edit.finish())
    }

    /// The pieces from the first to before the second place, when all of them go with the setting at `place`: nothing but
    /// headers of its section and settings of its name.
    fn emptied(&self, place: usize, name: &str, section: &str) -> Option<(usize, usize)> {
        let (before, after) = self.pieces.split_at(place);
        let settings = before.iter().rev().take_while(|piece| piece.is_setting(name)).count();
        let before = &before[..place - settings];
        let headers = before.iter().rev().take_while(|piece| piece.is_header_of(section)).count();
        let first = before.len() - headers;
        let commented = first > 0 && self.pieces[first - 1].what == What::Comment;
        let end = place + after.iter().take_while(|p| p.is_setting(name) || p.is_header_of(section)).count();
        let ends = self.pieces.get(end).is_none_or(|next| matches!(next.what, What::Header { .. }));
        (headers > 0 && !commented && ends).then_some((first, end))
    }

    /// Where the blanks before a piece begin that stand on its line.
    fn indent_of(&self, place: usize) -> usize {
        let floor = if place == 0 { self.begin } else { self.pieces[place - 1].to };
        floor + self.text[floor..self.pieces[place].from].trim_end_matches(is_blank).len()
    }

    /// The text in which `key` has `value`: in the place of the one it has, else behind the last setting of the last
    /// section of that name, else in a new section at the end.
    pub(super) fn with(&self, key: &Key, value: &str) -> Result<String, Several> {
        let (name, section, line) = (key.name(), key.section_name(), key.line(value));
        let mut edit = Edit::of(self.text);
        let mut places = self.places_of(&name);
        match (places.next(), places.next()) {
            (Some(_), Some(_)) => return Err(Several),
            (Some(place), None) => edit.replace(self.indent_of(place), self.pieces[place].to, &line),
            (None, _) => match self.end_of_section(&section) {
                Some(at) => edit.replace(at, at, &line),
                None => edit.replace(self.text.len(), self.text.len(), &(key.header() + &line)),
            },
        }
        Ok(edit.finish())
    }

    /// The text in which `key` has `value` beside the values it has, as the last one.
    pub(super) fn with_another(&self, key: &Key, value: &str) -> String {
        let mut edit = Edit::of(self.text);
        match self.end_of_section(&key.section_name()) {
            Some(at) => edit.replace(at, at, &key.line(value)),
            None => edit.replace(self.text.len(), self.text.len(), &(key.header() + &key.line(value))),
        }
        edit.finish()
    }

    /// Behind the last setting of the last section called `section`, or behind its header's line where it has none.
    fn end_of_section(&self, section: &str) -> Option<usize> {
        let header = self.pieces.iter().rposition(|piece| piece.is_header_of(section))?;
        let inside = self.pieces[header + 1..].iter().take_while(|piece| !matches!(piece.what, What::Header { .. }));
        let setting = inside.filter(|piece| matches!(piece.what, What::Setting { .. })).last();
        Some(setting.map_or_else(|| self.behind(header), |setting| setting.to))
    }

    /// Behind a piece, and behind the end of its line where that follows at once: a header is the one piece that does not
    /// hold the end of its line.
    fn behind(&self, place: usize) -> usize {
        let piece = &self.pieces[place];
        let mut pen = Pen { text: self.text, at: piece.to };
        if matches!(piece.what, What::Header { .. }) {
            pen.line_end();
        }
        pen.at
    }
}

/// Puts a changed text together from front to back.
struct Edit<'a> {
    old: &'a str,
    new: String,
    /// How much of `old` has been dealt with.
    done: usize,
}

impl<'a> Edit<'a> {
    fn of(old: &'a str) -> Edit<'a> {
        Edit { old, new: String::with_capacity(old.len() + 64), done: 0 }
    }

    /// `line` instead of what is from `from` to before `to`. What stays before it gets a line of its own.
    fn replace(&mut self, from: usize, to: usize, line: &str) {
        self.new.push_str(&self.old[self.done..from]);
        // (a new section can stand right behind a mark)
        let begins = self.new.is_empty() || (!line.is_empty() && self.new == "\u{feff}");
        if !begins && !self.new.ends_with('\n') {
            self.new.push('\n');
        }
        self.new.push_str(line);
        self.done = to;
    }

    fn finish(mut self) -> String {
        self.new.push_str(&self.old[self.done..]);
        self.new
    }
}

/// A blank inside a line. A CR counts wherever it stands.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r')
}

/// The letters of a section and of a setting.
fn of_a_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

fn starts_a_setting(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// Goes through a text. Where a method gives None, `at` is on the line that is wrong.
struct Pen<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Pen<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn skip(&mut self, of: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let skipped = &rest[..rest.len() - rest.trim_start_matches(of).len()];
        self.at += skipped.len();
        skipped
    }

    fn take(&mut self, wanted: char) -> bool {
        let is_there = self.peek() == Some(wanted);
        if is_there {
            self.at += wanted.len_utf8();
        }
        is_there
    }

    /// Goes over a line's end. The text's end is one too.
    fn line_end(&mut self) -> bool {
        let ends = ["\r\n", "\n"].into_iter().find(|end| self.rest().starts_with(end));
        self.at += ends.map_or(0, str::len);
        ends.is_some() || self.rest().is_empty()
    }

    /// `[section]`, `[section.name]` or `[section "name"]`.
    fn header(&mut self) -> Option<What> {
        self.take('[');
        let mut section = self.skip(|c| u8::try_from(c).is_ok_and(|byte| of_a_name(byte) || byte == b'.')).to_string();
        section.make_ascii_lowercase();
        let folded = self.skip(is_blank).is_empty();
        if folded {
            return (self.take(']') && !section.is_empty()).then_some(What::Header { section, folded });
        }
        if !self.take('"') {
            return None;
        }
        section.push('.');
        loop {
            section.push_str(self.skip(|c| !matches!(c, '"' | '\\' | '\n')));
            if self.take('"') {
                return self.take(']').then_some(What::Header { section, folded });
            }
            // a backslash stands before any letter that is meant as it is
            let escaped = if self.take('\\') { self.peek().filter(|c| *c != '\n')? } else { return None };
            section.push(escaped);
            self.at += escaped.len_utf8();
        }
    }

    /// `name = value` or `name` alone, in the section `section` (empty before the first header).
    fn setting(&mut self, section: &str) -> Option<What> {
        if !starts_a_setting(self.rest()) {
            return None;
        }
        let variable = self.skip(|c| u8::try_from(c).is_ok_and(of_a_name)).to_ascii_lowercase();
        let name = if section.is_empty() { variable } else { format!("{section}.{variable}") };
        self.skip(|c| matches!(c, ' ' | '\t'));
        if self.line_end() {
            return Some(What::Setting { name, value: None });
        }
        let value = if self.take('=') { self.right_side()? } else { return None };
        Some(What::Setting { name, value: Some(value) })
    }

    /// What follows the `=`, up to the end of the line that is not continued.
    fn right_side(&mut self) -> Option<String> {
        let mut value = String::new();
        // (blanks at the end do not count, unless they are quoted or the line goes on)
        let mut kept = 0;
        let mut quoted = false;
        while !self.line_end() {
            let c = self.peek()?;
            self.at += c.len_utf8();
            match c {
                '"' => quoted = !quoted,
                '\\' if self.line_end() => kept = value.len(),
                '\\' => {
                    let meant = match self.peek()? {
                        'n' => '\n',
                        't' => '\t',
                        'b' => '\u{8}',
                        c @ ('\\' | '"') => c,
                        _ => return None,
                    };
                    value.push(meant);
                    kept = value.len();
                    self.at += 1;
                }
                '#' | ';' if !quoted => {
                    self.skip(|c| c != '\n');
                }
                _ if is_blank(c) && !quoted => {
                    if !value.is_empty() {
                        value.push(c);
                    }
                }
                _ => {
                    value.push(c);
                    kept = value.len();
                }
            }
        }
        if quoted {
            // (on the line whose quote is open, not on the next one)
            self.at = self.text[..self.at].trim_end_matches('\n').len();
            return None;
        }
        value.truncate(kept);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn without(text: &str) -> Option<String> {
        Document::read(text).unwrap().without("one.key")
    }

    fn with(text: &str) -> String {
        Document::read(text).unwrap().with(&Key::parse("one.key").unwrap(), "v").unwrap()
    }

    /// Where lines end in CRLF, Git loses the CR of a blank line beside the change. Here it stays.
    #[test]
    fn the_lines_beside_a_change_keep_their_ends() {
        let text = "[one]\r\n\tkey = 1\r\n\r\n\tother = 2\r\n";
        assert_eq!(without(text).unwrap(), "[one]\r\n\r\n\tother = 2\r\n");
        assert_eq!(with(text), "[one]\r\n\tkey = v\n\r\n\tother = 2\r\n");
        assert_eq!(without("[two]\r\n\r\n[one]\r\n\tkey = 1\r\n").unwrap(), "[two]\r\n");
        // (a comment holds the end of its line: the blank line behind it goes)
        assert_eq!(without("\ta = 1 # c\n\n[one]\n\tkey = 1\n").unwrap(), "\ta = 1 # c\n");
    }

    /// Git writes a new section before a mark that is alone in its file.
    #[test]
    fn a_mark_stays_at_the_start() {
        assert_eq!(with("\u{feff}"), "\u{feff}[one]\n\tkey = v\n");
        assert_eq!(without("\u{feff}[one]\nkey\n").unwrap(), "\u{feff}\n");
    }

    #[test]
    fn the_wrong_line_is_told() {
        for (text, line) in [
            ("[one\n", 1),
            ("[one]\n\tkey 1\n", 2),
            ("[one]\n\tkey = \"a\n\tother = 1\n", 2),
            ("[one]\n\tkey = a\\\n\\x\n", 3),
            ("\n\n=", 3),
        ] {
            assert_eq!(Document::read(text).err(), Some(BadLine(line)), "{text:?}");
        }
    }
}
