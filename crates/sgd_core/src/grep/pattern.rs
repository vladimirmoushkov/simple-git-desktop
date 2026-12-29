//! The pattern of a search: Git's two languages (`-F` and `-E`) read into a tree, and that tree matched against lines.
//!
//! Finding the lines is the `regex` crate's work: its automaton is lazy with a cache of a fixed size, so the time grows
//! with the text and no pattern can hang a search. Two things it does not say as Git does: where the LONGEST match from
//! a place ends, and what a word is. For these a second matcher ([`Automaton`]) goes once over each line that was found,
//! from its end to its start, and knows for every start where the longest match ends.
//!
//! A call of the finder can't be stopped, and at its slowest it takes as many steps for a byte as the pattern has states.
//! So it gets only so much text at once ([`Matcher::bytes_at_once`]), and a line longer than that is the second
//! matcher's, which can be stopped.
//! What Git does is pinned by `tests/native_grep.rs`.

use crate::process::unsupported_error;
use anyhow::Result;
use regex::bytes::{Regex, RegexBuilder};
use regex_syntax::hir::{Class, HirKind};
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::OnceLock;

/// A person's pattern is far below these.
const MAX_PATTERN_BYTES: usize = 8192;
const MAX_DEPTH: usize = 100;
const MAX_STATES: usize = 30_000;
/// Git's own limit of a repetition count.
const MAX_REPEAT: u32 = 32_767;
/// What the compiled pattern may take, and the cache its matching may keep.
const COMPILED_LIMIT: usize = 4 << 20;
const CACHE_LIMIT: usize = 2 << 20;
/// The steps (states times bytes) of one call of the finder, which nothing can stop: a fraction of a second at its slowest.
const STEPS_AT_ONCE: usize = 32 << 20;
/// With so few states the finder has all of its automaton in its cache, and is never slow.
const FEW_STATES: usize = 8;
/// The steps between two looks at whether to stop.
const STEPS_TO_STOP: usize = 1 << 20;
/// The matches marked in one line, and the starts kept while looking for them.
const MAX_MARKS: usize = 256;
const MAX_STARTS: usize = 4096;

/// What a word is for `\w`, `\b`, `\<` and `\>` (the body of a class).
const WORD: &str = r"\p{Alphabetic}\p{Nd}_";
const SPACE: &str = r"\x{9}\x{B}-\x{D}\x{20}\x{1680}\x{2000}-\x{2006}\x{2008}-\x{200A}\x{2028}\x{2029}\x{205F}\x{3000}";

/// A pattern that Git would call an error, in words a person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadPattern {
    pub message: String,
    /// The character of the pattern, counted from 0, where it shows.
    pub at: Option<usize>,
}

impl std::fmt::Display for BadPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BadPattern {}

/// The operation of a refusal ([`crate::Unsupported`]) that is about the pattern, not about the repository.
pub const PATTERN_REFUSED: &str = "search for this pattern";

/// A pattern Git can search for and this engine cannot.
fn refused(reason: impl Into<String>) -> anyhow::Error {
    unsupported_error(PATTERN_REFUSED, reason)
}

fn too_large() -> anyhow::Error {
    refused("the pattern is too large")
}

// -------------------------------------------------------------------------------------------------------------------
// The tree

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Start,
    End,
    Boundary,
    NotBoundary,
    WordStart,
    WordEnd,
}

#[derive(Debug, Clone)]
enum Node {
    Literal(char),
    /// One character of a class, in the `regex` crate's syntax. No class takes a line feed.
    Set(String),
    Look(Look),
    Concat(Vec<Node>),
    Either(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
}

impl Node {
    /// Every match from one start has the same end.
    fn has_one_end(&self) -> bool {
        // (matches of one length end in one place, however they were made: `val(ue|id)`)
        self.length().is_some()
            || match self {
                Node::Literal(_) | Node::Set(_) | Node::Look(_) => true,
                Node::Concat(items) => items.iter().all(Node::has_one_end),
                Node::Either(_) => false,
                Node::Repeat(inner, min, max) => *max == Some(*min) && inner.has_one_end(),
            }
    }

    /// How many characters every match has; None where they differ.
    fn length(&self) -> Option<usize> {
        match self {
            Node::Literal(_) | Node::Set(_) => Some(1),
            Node::Look(_) => Some(0),
            Node::Concat(items) => items.iter().try_fold(0usize, |sum, item| sum.checked_add(item.length()?)),
            Node::Either(branches) => {
                let first = branches.first()?.length()?;
                branches.iter().all(|branch| branch.length() == Some(first)).then_some(first)
            }
            Node::Repeat(inner, min, max) if *max == Some(*min) => inner.length()?.checked_mul(*min as usize),
            Node::Repeat(..) => None,
        }
    }

    /// It takes one text and nothing else.
    fn is_text(&self) -> bool {
        match self {
            Node::Literal(_) => true,
            Node::Concat(items) => items.iter().all(Node::is_text),
            _ => false,
        }
    }

    fn asks_about_words(&self) -> bool {
        match self {
            Node::Look(look) => !matches!(look, Look::Start | Look::End),
            Node::Literal(_) | Node::Set(_) => false,
            Node::Concat(items) | Node::Either(items) => items.iter().any(Node::asks_about_words),
            Node::Repeat(inner, ..) => inner.asks_about_words(),
        }
    }

    /// How many states the automaton of this would have, near enough; saturating.
    fn states(&self) -> usize {
        match self {
            Node::Literal(_) | Node::Set(_) | Node::Look(_) => 1,
            Node::Concat(items) => items.iter().fold(0, |sum, item| sum.saturating_add(item.states())),
            Node::Either(items) => items.iter().fold(items.len(), |sum, item| sum.saturating_add(item.states())),
            Node::Repeat(inner, min, max) => {
                let copies = max.unwrap_or(min.saturating_add(1)).max(1) as usize;
                inner.states().saturating_add(1).saturating_mul(copies)
            }
        }
    }

    /// The pattern for the `regex` crate. Word assertions are left out (the matches of what is left are a superset);
    /// with `any` every class is one character of any kind (a smaller superset).
    fn write(&self, out: &mut String, any: bool) {
        match self {
            Node::Literal(c) => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
            Node::Set(set) => out.push_str(if any { "." } else { set }),
            Node::Look(Look::Start) => out.push('^'),
            Node::Look(Look::End) => out.push('$'),
            Node::Look(_) => out.push_str("(?:)"),
            Node::Concat(items) => items.iter().for_each(|item| item.write(out, any)),
            Node::Either(branches) => {
                out.push_str("(?:");
                for (place, branch) in branches.iter().enumerate() {
                    if place > 0 {
                        out.push('|');
                    }
                    branch.write(out, any);
                }
                out.push(')');
            }
            Node::Repeat(inner, min, max) => {
                out.push_str("(?:");
                inner.write(out, any);
                out.push(')');
                out.push_str(&match (min, max) {
                    (0, None) => "*".to_string(),
                    (min, None) => format!("{{{min},}}"),
                    (min, Some(max)) => format!("{{{min},{max}}}"),
                });
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------------------------
// Reading Git's language

struct Parser<'p> {
    chars: &'p [char],
    at: usize,
    /// Where this line of the pattern begins in the whole.
    base: usize,
    ignore_case: bool,
    depth: usize,
}

enum Element {
    Char(char),
    Class(String),
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.at += usize::from(c.is_some());
        c
    }

    fn bad(&self, at: usize, message: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(BadPattern { message: message.into(), at: Some(self.base + at) })
    }

    fn either(&mut self, in_group: bool) -> Result<Node> {
        let mut branches = vec![self.sequence(in_group)?];
        while self.peek() == Some('|') {
            self.at += 1;
            branches.push(self.sequence(in_group)?);
        }
        Ok(if branches.len() == 1 { branches.swap_remove(0) } else { Node::Either(branches) })
    }

    fn sequence(&mut self, in_group: bool) -> Result<Node> {
        let mut pieces = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || (c == ')' && in_group) {
                break;
            }
            let (mut node, repeats) = self.atom()?;
            let mut stacked = self.depth;
            while let Some(sign @ ('*' | '+' | '?' | '{')) = self.peek() {
                if !repeats {
                    return Err(self.bad(self.at, format!("There is nothing before {sign} to repeat.")));
                }
                self.at += 1;
                let (min, max) = match sign {
                    '*' => (0, None),
                    '+' => (1, None),
                    '?' => (0, Some(1)),
                    _ => self.interval()?,
                };
                stacked += 1;
                if stacked > MAX_DEPTH {
                    return Err(too_large());
                }
                node = Node::Repeat(Box::new(node), min, max);
            }
            pieces.push(node);
        }
        Ok(Node::Concat(pieces))
    }

    /// The next piece, and whether it can be repeated.
    fn atom(&mut self) -> Result<(Node, bool)> {
        let at = self.at;
        let Some(c) = self.next() else { return Ok((Node::Concat(Vec::new()), true)) };
        Ok(match c {
            '(' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(too_large());
                }
                let inside = self.either(true)?;
                if self.next() != Some(')') {
                    return Err(self.bad(at, "The ( has no closing )."));
                }
                self.depth -= 1;
                (inside, true)
            }
            '[' => (self.bracket()?, true),
            '.' => (Node::Set(r"[^\x00\n]".to_string()), true),
            '^' => (Node::Look(Look::Start), false),
            '$' => (Node::Look(Look::End), false),
            '*' | '+' | '?' | '{' => return Err(self.bad(at, format!("There is nothing before {c} to repeat."))),
            '\\' => self.escape()?,
            _ => (self.literal(c), true),
        })
    }

    fn escape(&mut self) -> Result<(Node, bool)> {
        let at = self.at - 1;
        let Some(c) = self.next() else { return Err(self.bad(at, "A pattern can't end with \\.")) };
        let set = |set: String| (Node::Set(set), true);
        let look = |look| (Node::Look(look), false);
        Ok(match c {
            'w' => set(format!("[{WORD}]")),
            'W' => set(format!(r"[^{WORD}\n]")),
            's' => set(format!("[{SPACE}]")),
            'S' => set(format!(r"[^{SPACE}\n]")),
            '<' => look(Look::WordStart),
            '>' => look(Look::WordEnd),
            'b' => look(Look::Boundary),
            'B' => look(Look::NotBoundary),
            '1'..='9' => return Err(refused(format!("back references such as \\{c} are not supported"))),
            '`' | '\'' => {
                return Err(refused(format!(
                    "\\{c} is not supported: ^ and $ stand for the start and the end of a line"
                )));
            }
            _ => (self.literal(c), true),
        })
    }

    fn literal(&self, c: char) -> Node {
        match self.ignore_case.then(|| folds().forms(c)).flatten() {
            Some(forms) => Node::Set(format!("[{}]", forms.iter().map(|form| code(*form)).collect::<String>())),
            None => Node::Literal(c),
        }
    }

    /// The counts of `{…}`; the `{` is read.
    fn interval(&mut self) -> Result<(u32, Option<u32>)> {
        let open = self.at - 1;
        let Some(length) = self.chars[self.at..].iter().position(|&c| c == '}') else {
            return Err(self.bad(open, "The { has no closing }."));
        };
        let inside: String = self.chars[self.at..self.at + length].iter().collect();
        self.at += length + 1;
        let wrong = "Between { and } stands a number, or two in order: {2}, {2,} or {2,5}.";
        let number = |text: &str| -> Result<u32> {
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(self.bad(open, wrong));
            }
            match text.parse::<u32>() {
                Ok(value) if value <= MAX_REPEAT => Ok(value),
                _ => Err(self.bad(open, format!("A repeat count can't be larger than {MAX_REPEAT}."))),
            }
        };
        let (min, max) = match inside.split_once(',') {
            None => {
                let count = number(&inside)?;
                (count, Some(count))
            }
            Some((low, high)) => {
                let min = if low.is_empty() { 0 } else { number(low)? };
                let max = if high.is_empty() { None } else { Some(number(high)?) };
                (min, max)
            }
        };
        if max.is_some_and(|max| max < min) {
            return Err(self.bad(open, wrong));
        }
        Ok((min, max))
    }

    /// A bracket expression; the `[` is read.
    fn bracket(&mut self) -> Result<Node> {
        let open = self.at - 1;
        let negated = self.peek() == Some('^');
        self.at += usize::from(negated);
        let mut members: Vec<(char, char)> = Vec::new();
        let mut classes = String::new();
        let mut first = true;
        // The item before is a range or a class: a `-` after it can't begin another range.
        let mut closed = false;
        loop {
            let Some(c) = self.peek() else { return Err(self.unclosed(open)) };
            if c == ']' && !first {
                self.at += 1;
                break;
            }
            let another = self.chars.get(self.at + 1).is_some_and(|&next| next != ']');
            if c == '-' && closed && another && !first {
                return Err(self.bad(self.at, "A - after a range or a class can't make another range."));
            }
            first = false;
            let start = match self.element(open)? {
                Element::Class(body) => {
                    classes.push_str(&body);
                    closed = true;
                    continue;
                }
                Element::Char(start) => start,
            };
            if self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|&next| next != ']') {
                let dash = self.at;
                self.at += 1;
                let wrong = "A range goes from one character to a later one: [a-z].";
                let end = match self.element(open)? {
                    Element::Char(end) => end,
                    Element::Class(_) => return Err(self.bad(dash, wrong)),
                };
                if self.ignore_case && start.is_ascii() && end.is_ascii() {
                    // Git compares capitals here: `[0-z]` is `[0-Z]`, and takes no `_`. (The small letters come below.)
                    let (first, last) = (start.to_ascii_uppercase(), end.to_ascii_uppercase());
                    if first > last && start <= end {
                        let why = "Where case is ignored, the ends of a range count as capitals, and here the first one comes later.";
                        return Err(self.bad(dash, why));
                    }
                    if first > last {
                        return Err(self.bad(dash, wrong));
                    }
                    let parts = [(first, last.min('`')), (first.max('{'), last)];
                    members.extend(parts.into_iter().filter(|(from, to)| from <= to));
                } else if start <= end {
                    members.push((start, end));
                } else {
                    return Err(self.bad(dash, wrong));
                }
                closed = true;
            } else {
                members.push((start, start));
                closed = false;
            }
        }
        let mut body = String::new();
        for &(start, end) in &members {
            body.push_str(&code(start));
            if end != start {
                body.push('-');
                body.push_str(&code(end));
            }
        }
        if self.ignore_case {
            let inside = |c: char| members.iter().any(|&(start, end)| start <= c && c <= end);
            for group in folds().groups.iter().filter(|group| group.iter().any(|&c| inside(c))) {
                body.extend(group.iter().filter(|&&c| !inside(c)).map(|&c| code(c)));
            }
        }
        body.push_str(&classes);
        let holds_line_feed = members.iter().any(|&(start, end)| start <= '\n' && '\n' <= end);
        Ok(Node::Set(match (negated, holds_line_feed) {
            (true, _) => format!(r"[^{body}\n]"),
            (false, true) => format!(r"[[{body}]&&[^\n]]"),
            (false, false) => format!("[{body}]"),
        }))
    }

    fn unclosed(&self, open: usize) -> anyhow::Error {
        self.bad(open, "The [ has no closing ].")
    }

    /// One item of a bracket expression: a character, `[.c.]`, `[=c=]` or `[:name:]`.
    fn element(&mut self, open: usize) -> Result<Element> {
        let at = self.at;
        let Some(c) = self.next() else { return Err(self.unclosed(open)) };
        let delimiter = match (c, self.peek()) {
            ('[', Some(delimiter @ (':' | '.' | '='))) => delimiter,
            _ => return Ok(Element::Char(c)),
        };
        self.at += 1;
        let from = self.at;
        let ends_at = |place: &usize| self.chars[*place] == delimiter && self.chars.get(place + 1) == Some(&']');
        let Some(end) = (from..self.chars.len()).find(ends_at) else { return Err(self.unclosed(open)) };
        let name: String = self.chars[from..end].iter().collect();
        self.at = end + 2;
        if delimiter == ':' {
            return match class(&name, self.ignore_case) {
                Some(body) => Ok(Element::Class(body)),
                None => Err(self.bad(at, format!("[[:{name}:]] is not a class of characters."))),
            };
        }
        let mut inside = name.chars();
        match (inside.next(), inside.next()) {
            (Some(one), None) => Ok(Element::Char(one)),
            _ => Err(self.bad(at, format!("[{delimiter}{name}{delimiter}] is not one character."))),
        }
    }
}

/// The body of a class that has a name, as Git's answers under a UTF-8 system show it.
fn class(name: &str, ignore_case: bool) -> Option<String> {
    let graph = format!(r"[^\p{{Cn}}\p{{Cc}}{SPACE}]");
    Some(match name {
        // (where the case is ignored, upper and lower are every letter, those without a case too)
        "upper" | "lower" if ignore_case => return class("alpha", false),
        "alpha" => r"\p{Alphabetic}[\p{Nd}--[0-9]]".to_string(),
        "digit" => "0-9".to_string(),
        "alnum" => r"\p{Alphabetic}\p{Nd}".to_string(),
        "upper" => r"\p{Uppercase}\p{Lt}".to_string(),
        "lower" => r"\p{Lowercase}\p{Lt}".to_string(),
        "space" => SPACE.to_string(),
        "blank" => r"\x{9}\x{20}\x{1680}\x{2000}-\x{2006}\x{2008}-\x{200A}\x{205F}\x{3000}".to_string(),
        "cntrl" => r"\x{0}-\x{9}\x{B}-\x{1F}\x{7F}-\x{9F}\x{2028}\x{2029}".to_string(),
        "xdigit" => "0-9A-Fa-f".to_string(),
        "graph" => graph,
        "print" => r"[^\p{Cn}\p{Cc}\x{2028}\x{2029}]".to_string(),
        "punct" => format!(r"[{graph}--[\p{{Alphabetic}}\p{{Nd}}]]"),
        _ => return None,
    })
}

fn code(c: char) -> String {
    format!(r"\x{{{:X}}}", c as u32)
}

// -------------------------------------------------------------------------------------------------------------------
// Ignoring case

/// The characters that are one when case is ignored: those with the same upper-case letter.
struct Folds {
    groups: Vec<Vec<char>>,
    group_of: std::collections::HashMap<char, usize>,
}

impl Folds {
    fn forms(&self, c: char) -> Option<&[char]> {
        self.group_of.get(&c).map(|&group| self.groups[group].as_slice())
    }
}

fn folds() -> &'static Folds {
    static FOLDS: OnceLock<Folds> = OnceLock::new();
    FOLDS.get_or_init(|| {
        let one = |mut letters: std::char::ToUppercase| match (letters.next(), letters.next()) {
            (Some(letter), None) => Some(letter),
            _ => None,
        };
        // A letter whose upper case is more than one character has the letter that is its lower case, if any has.
        let mut above = std::collections::HashMap::new();
        for c in (0..0x2_0000).filter_map(char::from_u32) {
            let mut lower = c.to_lowercase();
            if let (Some(small), None) = (lower.next(), lower.next())
                && small != c
            {
                above.entry(small).or_insert(c);
            }
        }
        let mut same: BTreeMap<char, Vec<char>> = BTreeMap::new();
        for c in (0..0x2_0000).filter_map(char::from_u32) {
            let upper = one(c.to_uppercase()).or_else(|| above.get(&c).copied().filter(|_| c != 'ß'));
            same.entry(upper.unwrap_or(c)).or_default().push(c);
        }
        let groups: Vec<Vec<char>> = same.into_values().filter(|group| group.len() > 1).collect();
        let group_of = groups.iter().enumerate().flat_map(|(place, group)| group.iter().map(move |&c| (c, place)));
        let group_of = group_of.collect();
        Folds { groups, group_of }
    })
}

// -------------------------------------------------------------------------------------------------------------------
// The second matcher

/// One class of characters, for the second matcher: read by the finder's own parser, so both take the same.
struct CharSet {
    ascii: u128,
    /// First and last of each run of characters, in order.
    runs: Vec<(char, char)>,
}

impl CharSet {
    fn class(syntax: &str) -> Result<CharSet> {
        let tree = regex_syntax::parse(syntax).map_err(|error| {
            log::warn!("a class of characters could not be read: {error}");
            refused("it could not be prepared")
        })?;
        let runs = match tree.kind() {
            HirKind::Class(Class::Unicode(class)) => class.iter().map(|run| (run.start(), run.end())).collect(),
            // (a class of one character)
            HirKind::Literal(one) => String::from_utf8_lossy(&one.0).chars().map(|c| (c, c)).collect(),
            // (one that takes nothing)
            _ => Vec::new(),
        };
        Ok(CharSet::of(runs))
    }

    fn of(runs: Vec<(char, char)>) -> CharSet {
        let is = |byte: u8| runs.iter().any(|&(start, end)| (start..=end).contains(&char::from(byte)));
        let ascii = (0..128u8).filter(|&byte| is(byte)).fold(0u128, |bits, byte| bits | 1 << byte);
        CharSet { ascii, runs }
    }

    fn holds(&self, c: char) -> bool {
        match u32::from(c) {
            code @ 0..128 => self.ascii >> code & 1 == 1,
            _ => {
                let after = self.runs.partition_point(|&(start, _)| start <= c);
                after > 0 && c <= self.runs[after - 1].1
            }
        }
    }
}

#[derive(Clone, Copy)]
enum State {
    Take(usize, usize),
    Split(usize, usize),
    Look(Look, usize),
    Match,
}

/// The automaton of the pattern read backwards.
struct Automaton {
    states: Vec<State>,
    start: usize,
}

/// The classes of all automata, and the one that says what a word is.
struct Sets {
    sets: Vec<CharSet>,
    known: std::collections::HashMap<String, usize>,
    word: usize,
}

impl Sets {
    fn new() -> Result<Sets> {
        let word = CharSet::class(&format!("[{WORD}]"))?;
        Ok(Sets { sets: vec![word], known: Default::default(), word: 0 })
    }

    fn class(&mut self, syntax: &str) -> Result<usize> {
        if let Some(&place) = self.known.get(syntax) {
            return Ok(place);
        }
        self.sets.push(CharSet::class(syntax)?);
        self.known.insert(syntax.to_string(), self.sets.len() - 1);
        Ok(self.sets.len() - 1)
    }

    fn one(&mut self, c: char) -> usize {
        let key = format!("\0{c}");
        *self.known.entry(key).or_insert_with(|| {
            self.sets.push(CharSet::of(vec![(c, c)]));
            self.sets.len() - 1
        })
    }
}

/// The character that ends at `at`, if the bytes there are text, and where it begins.
fn char_before(line: &[u8], at: usize) -> (Option<char>, usize) {
    let byte = line[at - 1];
    if byte.is_ascii() {
        return (Some(byte as char), at - 1);
    }
    for back in 2..=4.min(at) {
        if line[at - back] & 0xC0 != 0x80 {
            return match std::str::from_utf8(&line[at - back..at]) {
                Ok(text) => (text.chars().next(), at - back),
                Err(_) => (None, at - 1),
            };
        }
    }
    (None, at - 1)
}

fn char_after(line: &[u8], at: usize) -> Option<char> {
    let length = match *line.get(at)? {
        0..0x80 => 1,
        0xC0..0xE0 => 2,
        0xE0..0xF0 => 3,
        _ => 4,
    };
    std::str::from_utf8(line.get(at..at + length)?).ok()?.chars().next()
}

/// What a line's pass through an automaton works in, kept from line to line.
#[derive(Default)]
pub(super) struct Scratch {
    /// For each state the place at which it was last put on a list. Places go on from pass to pass, so that nothing has to
    /// be cleared between them.
    seen: Vec<usize>,
    places: usize,
    steps: usize,
    current: Threads,
    next: Threads,
    stack: Vec<usize>,
}

impl Scratch {
    /// So many steps were made: whether to stop, asked now and then.
    pub(super) fn worked(&mut self, steps: usize, stop: &dyn Fn() -> bool) -> bool {
        self.steps = self.steps.saturating_add(steps);
        self.steps >= STEPS_TO_STOP && std::mem::take(&mut self.steps) > 0 && stop()
    }
}

/// The lists of one pass.
#[derive(Default)]
struct Threads {
    /// The states that take a character, each with the end of its match: a later end comes first and wins.
    list: Vec<(usize, usize)>,
    matched: Option<usize>,
}

impl Threads {
    fn clear(&mut self) {
        self.list.clear();
        self.matched = None;
    }
}

impl Automaton {
    fn new(tree: &Node, sets: &mut Sets) -> Result<Automaton> {
        let mut automaton = Automaton { states: vec![State::Match], start: 0 };
        automaton.start = automaton.build(tree, 0, sets)?;
        Ok(automaton)
    }

    fn push(&mut self, state: State) -> usize {
        self.states.push(state);
        self.states.len() - 1
    }

    /// The states of `node` read backwards, followed by `next`; returns where they begin.
    fn build(&mut self, node: &Node, next: usize, sets: &mut Sets) -> Result<usize> {
        if self.states.len() > MAX_STATES {
            return Err(too_large());
        }
        Ok(match node {
            Node::Literal(c) => {
                let set = sets.one(*c);
                self.push(State::Take(set, next))
            }
            Node::Set(syntax) => {
                let set = sets.class(syntax)?;
                self.push(State::Take(set, next))
            }
            Node::Look(look) => self.push(State::Look(*look, next)),
            // (the text is read from its end: the last item is met first, so it is built last)
            Node::Concat(items) => {
                let mut start = next;
                for item in items {
                    start = self.build(item, start, sets)?;
                }
                start
            }
            Node::Either(branches) => {
                let mut start = None;
                for branch in branches {
                    let own = self.build(branch, next, sets)?;
                    start = Some(match start {
                        None => own,
                        Some(other) => self.push(State::Split(other, own)),
                    });
                }
                start.unwrap_or(next)
            }
            Node::Repeat(inner, min, max) => {
                let mut start = match max {
                    None => {
                        let again = self.push(State::Match);
                        let body = self.build(inner, again, sets)?;
                        self.states[again] = State::Split(body, next);
                        again
                    }
                    Some(max) => {
                        let mut start = next;
                        for _ in *min..*max {
                            let body = self.build(inner, start, sets)?;
                            start = self.push(State::Split(body, next));
                        }
                        start
                    }
                };
                for _ in 0..*min {
                    start = self.build(inner, start, sets)?;
                }
                start
            }
        })
    }

    fn looks(&self, look: Look, line: &[u8], at: usize, word: &CharSet) -> bool {
        match look {
            Look::Start => at == 0,
            Look::End => at == line.len(),
            _ => {
                // (a byte that is no text counts here as the letter it is in Latin-1, as Git takes it: `\b` finds no word
                // after the é of a file in that encoding)
                let before = at > 0 && word.holds(char_before(line, at).0.unwrap_or(line[at - 1].into()));
                let after = at < line.len() && word.holds(char_after(line, at).unwrap_or(line[at].into()));
                match look {
                    Look::Boundary => before != after,
                    Look::NotBoundary => before == after,
                    Look::WordStart => !before && after,
                    _ => before && !after,
                }
            }
        }
    }

    /// For each start in `line`, at or after `lowest`, at which a match begins, the end of the longest one: told from the
    /// last start to the first. One pass, whatever the pattern.
    fn longest_ends(
        &self,
        sets: &Sets,
        line: &[u8],
        lowest: usize,
        scratch: &mut Scratch,
        stop: &dyn Fn() -> bool,
        mut found: impl FnMut(usize, usize),
    ) {
        if scratch.seen.len() < self.states.len() {
            scratch.seen.resize(self.states.len(), usize::MAX);
        }
        let first_place = scratch.places;
        scratch.places += line.len() + 1;
        scratch.current.clear();
        let mut at = line.len();
        loop {
            // The match that ends here comes last: one that ends later wins.
            let Scratch { seen, current, next, stack, .. } = &mut *scratch;
            self.add(sets, line, self.start, at, at, first_place, seen, stack, current);
            if let Some(end) = current.matched {
                found(at, end);
            }
            let steps = current.list.len() + 1;
            if at <= lowest {
                break;
            }
            let (c, before) = char_before(line, at);
            next.clear();
            for &(state, end) in &current.list {
                if let State::Take(set, to) = self.states[state]
                    && c.is_some_and(|c| sets.sets[set].holds(c))
                {
                    self.add(sets, line, to, end, before, first_place, seen, stack, next);
                }
            }
            std::mem::swap(current, next);
            at = before;
            if scratch.worked(steps, stop) {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        sets: &Sets,
        line: &[u8],
        state: usize,
        end: usize,
        at: usize,
        first_place: usize,
        seen: &mut [usize],
        stack: &mut Vec<usize>,
        threads: &mut Threads,
    ) {
        stack.push(state);
        while let Some(state) = stack.pop() {
            if std::mem::replace(&mut seen[state], first_place + at) == first_place + at {
                continue;
            }
            match self.states[state] {
                State::Split(one, other) => stack.extend([one, other]),
                State::Look(look, next) => {
                    if self.looks(look, line, at, &sets.sets[sets.word]) {
                        stack.push(next);
                    }
                }
                State::Take(..) => threads.list.push((state, end)),
                State::Match => {
                    threads.matched.get_or_insert(end);
                }
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------------------------
// The matcher

/// What a line holds: where its first match starts, and the matches that begin soon after it (not the empty ones).
pub(super) struct Found {
    pub column: usize,
    pub marks: Vec<Range<usize>>,
}

pub(super) struct Matcher {
    finder: Regex,
    /// The finder's matches are the pattern's, with one end for each start.
    exact: bool,
    whole_words: bool,
    states: usize,
    /// The finder may get a text of any length at once.
    quick: bool,
    /// Empty when the finder is exact and quick. With whole words one for each line of the pattern, which Git judges each
    /// by itself; else one for all.
    automata: Vec<Automaton>,
    sets: Sets,
}

/// A byte that belongs to a word for `-w`: Git asks about ASCII only.
fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The start of the character after the one at `at`.
fn after(line: &[u8], at: usize) -> usize {
    let mut next = at + 1;
    while next < line.len() && line[next] & 0xC0 == 0x80 {
        next += 1;
    }
    next
}

impl Matcher {
    pub(super) fn new(pattern: &str, fixed: bool, ignore_case: bool, whole_words: bool) -> Result<Matcher> {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(too_large());
        }
        if pattern.contains('\0') {
            return Err(anyhow::Error::new(BadPattern { message: "A pattern can't hold a NUL.".into(), at: None }));
        }
        // A line feed separates patterns, any of which may match (as in Git).
        let mut trees = Vec::new();
        let mut base = 0;
        for line in pattern.split('\n') {
            let chars: Vec<char> = line.chars().collect();
            let mut parser = Parser { chars: &chars, at: 0, base, ignore_case, depth: 0 };
            trees.push(if fixed {
                Node::Concat(chars.iter().map(|&c| parser.literal(c)).collect())
            } else {
                parser.either(false)?
            });
            base += chars.len() + 1;
        }
        let states: usize = trees.iter().fold(0, |sum, tree| sum.saturating_add(tree.states()));
        if states > MAX_STATES {
            return Err(too_large());
        }
        // (one text as it is needs no automaton at all)
        let quick = states <= FEW_STATES || (trees.len() == 1 && trees[0].is_text());
        let one_end = trees.len() == 1 && trees[0].has_one_end();
        let asks_about_words = trees.iter().any(Node::asks_about_words);
        let build = |any: bool| {
            let mut syntax = String::new();
            for (place, tree) in trees.iter().enumerate() {
                if place > 0 {
                    syntax.push('|');
                }
                syntax.push_str("(?:");
                tree.write(&mut syntax, any);
                syntax.push(')');
            }
            RegexBuilder::new(&syntax).multi_line(true).size_limit(COMPILED_LIMIT).dfa_size_limit(CACHE_LIMIT).build()
        };
        // Classes that are too large to compile many times over are taken as any character, and the second matcher
        // decides.
        let (finder, narrow) = match build(false) {
            Ok(finder) => (finder, true),
            Err(regex::Error::CompiledTooBig(_)) => (build(true).map_err(|_| too_large())?, false),
            Err(error) => {
                log::warn!("a pattern could not be compiled: {error}");
                return Err(refused("it could not be prepared"));
            }
        };
        let exact = one_end && !asks_about_words && narrow;
        let mut sets = Sets::new()?;
        let mut automata = Vec::new();
        if !exact || !quick {
            if whole_words {
                for tree in &trees {
                    automata.push(Automaton::new(tree, &mut sets)?);
                }
            } else {
                let tree = if trees.len() == 1 { trees.swap_remove(0) } else { Node::Either(trees) };
                automata.push(Automaton::new(&tree, &mut sets)?);
            }
        }
        Ok(Matcher { finder, exact, whole_words, states, quick, automata, sets })
    }

    /// How much text the finder may get at once, unless it is one line.
    pub(super) fn bytes_at_once(&self) -> usize {
        if self.quick { usize::MAX } else { STEPS_AT_ONCE / self.states }
    }

    /// The steps the finder takes for so many bytes, at its slowest.
    pub(super) fn work_of(&self, bytes: usize) -> usize {
        bytes.saturating_add(1).saturating_mul(self.states.max(1))
    }

    /// The next place in `text`, at or after `from`, where a line may match: in the line of that place or later. `^` and
    /// `$` are the starts and ends of lines.
    pub(super) fn candidate(&self, text: &[u8], from: usize) -> Option<usize> {
        self.finder.find_at(text, from).map(|found| found.start())
    }

    /// Whether `line` (without its line feed) matches; `first` is where the finder found something in it, None for a line it
    /// was not asked about. `window`: the matches that start so far after the first one are told.
    pub(super) fn judge(
        &self,
        line: &[u8],
        first: Option<usize>,
        window: usize,
        scratch: &mut Scratch,
        stop: &dyn Fn() -> bool,
    ) -> Option<Found> {
        match (first.filter(|_| self.exact), self.whole_words) {
            (Some(first), false) => {
                let mut marks = Vec::new();
                for found in self.finder.find_iter(line) {
                    if found.start() > first.saturating_add(window) || marks.len() >= MAX_MARKS {
                        break;
                    }
                    if !found.is_empty() {
                        marks.push(found.range());
                    }
                }
                Some(Found { column: first, marks })
            }
            (Some(first), true) => self.judge_words_exact(line, first, window, scratch, stop),
            // (no match starts before what the finder found first)
            (None, _) => self.judge_by_automata(line, first.unwrap_or(0), window, scratch, stop),
        }
    }

    fn judge_words_exact(
        &self,
        line: &[u8],
        first: usize,
        window: usize,
        scratch: &mut Scratch,
        stop: &dyn Fn() -> bool,
    ) -> Option<Found> {
        let mut column = None;
        let mut marks: Vec<Range<usize>> = Vec::new();
        let mut from = first;
        while from <= line.len()
            && let Some(found) = self.finder.find_at(line, from)
        {
            if column.is_some_and(|column: usize| found.start() > column.saturating_add(window))
                || marks.len() >= MAX_MARKS
            {
                break;
            }
            if is_word(line, found.start(), found.end()) {
                column.get_or_insert(found.start());
                if marks.last().is_none_or(|last| last.end <= found.start()) {
                    marks.push(found.range());
                }
            }
            let next = after(line, found.start());
            // No word starts right after a byte of one.
            let Some(at) = line[next - 1..].iter().position(|&byte| !word_byte(byte)) else { break };
            from = next + at;
            if scratch.worked(self.work_of(found.end() - found.start()) + (from - next), stop) {
                break;
            }
        }
        column.map(|column| Found { column, marks })
    }

    fn judge_by_automata(
        &self,
        line: &[u8],
        first: usize,
        window: usize,
        scratch: &mut Scratch,
        stop: &dyn Fn() -> bool,
    ) -> Option<Found> {
        // The starts of matches, the first ones only, each with its longest end.
        let starts: VecDeque<(usize, usize)> = if self.whole_words {
            let mut all = BTreeMap::new();
            for automaton in &self.automata {
                automaton.longest_ends(&self.sets, line, first, scratch, stop, |start, end| {
                    if !is_word(line, start, end) {
                        return;
                    }
                    let longest = all.entry(start).or_insert(end);
                    *longest = (*longest).max(end);
                    while all.len() > MAX_STARTS || all.last_key_value().is_some_and(|(&last, _)| last - start > window)
                    {
                        all.pop_last();
                    }
                });
            }
            all.into_iter().collect()
        } else {
            let mut starts = VecDeque::new();
            for automaton in &self.automata {
                automaton.longest_ends(&self.sets, line, first, scratch, stop, |start, end| {
                    starts.push_front((start, end));
                    while starts.len() > MAX_STARTS || starts.back().is_some_and(|&(last, _)| last - start > window) {
                        starts.pop_back();
                    }
                });
            }
            starts
        };
        let column = starts.front()?.0;
        let mut marks = Vec::new();
        let mut covered = 0;
        for (start, end) in starts {
            if start >= covered && end > start && marks.len() < MAX_MARKS {
                marks.push(start..end);
                covered = end;
            }
        }
        Some(Found { column, marks })
    }
}

/// Whether the match at `start..end` is a word for `-w`: not empty, and no word byte beside it.
fn is_word(line: &[u8], start: usize, end: usize) -> bool {
    end > start && (start == 0 || !word_byte(line[start - 1])) && line.get(end).is_none_or(|&next| !word_byte(next))
}
