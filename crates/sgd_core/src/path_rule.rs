//! One pattern of a `.gitignore`, a `.gitattributes` or a sparse checkout, made ready to be asked about many paths.
//!
//! A pattern is cut at its slashes, like the path it is held against, and part is compared with part. So `*`, `?` and
//! `[...]` cannot reach over a `/`, and only `**` as a whole part stands for folders: in `a**/f` the stars belong to the
//! part `a**`, which is one folder. Two loops do the work, one over the parts and one over the bytes of a part. Each goes
//! back to its latest star only: what an earlier star could take instead, the latest one can take as well. That keeps the
//! time of `*a*a*a*b` below pattern times path, where trying every star would double it with each.
//!
//! What Git does with odd patterns (a bracket without an end, a range backwards, capital letters with
//! `core.ignoreCase`) is measured by `tests/native_patterns.rs`.

/// The bytes a `?` or a bracket accepts.
type Bytes = [bool; 256];

#[derive(Debug, Clone)]
enum Piece {
    Byte(u8),
    One,
    Of(Box<Bytes>),
    Many,
}

impl Piece {
    fn byte(&self) -> Option<u8> {
        if let Piece::Byte(byte) = self { Some(*byte) } else { None }
    }
}

#[derive(Debug, Clone)]
enum Part {
    /// No wildcard: most patterns are names.
    Name(Vec<u8>),
    /// A single `*` between two texts, either of which may be empty (`*.o`, `build-*`).
    Around(Vec<u8>, Vec<u8>),
    Pieces(Vec<Piece>),
    /// `**`: any number of folders, but at least so many.
    Folders {
        least: usize,
    },
}

/// A path to hold against patterns.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked<'a> {
    path: &'a [u8],
    name: &'a [u8],
    is_folder: bool,
}

impl<'a> Asked<'a> {
    /// `path` has `/` between its parts. One at its end leaves an empty name, which `*` matches and no word does.
    pub(crate) fn new(path: &'a [u8], is_folder: bool) -> Asked<'a> {
        let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
        Asked { path, name, is_folder }
    }

    /// The same path as seen from `folder`, which must be a folder it lies in ("" for the top).
    pub(crate) fn within(self, folder: &[u8]) -> Asked<'a> {
        let above = if folder.is_empty() { 0 } else { folder.len() + 1 };
        Asked { path: self.path.get(above..).unwrap_or_default(), ..self }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PathRule {
    /// None: the pattern cannot be read (a bracket or a `\` without its end) and matches nothing.
    parts: Option<Vec<Part>>,
    /// The pattern has no `/` before its end, so the name decides, in whatever folder it is.
    any_folder: bool,
    only_folders: bool,
    fold: bool,
    /// The bytes a match must begin and end with, where the pattern names them. A checkout asks some hundred rules about
    /// each path and nearly all fail here, before anything else of the rule is read.
    starts: Option<u8>,
    ends: Option<u8>,
}

impl PathRule {
    /// `fold`: `core.ignoreCase`.
    pub(crate) fn new(pattern: &[u8], fold: bool) -> PathRule {
        let (pattern, only_folders) = pattern.strip_suffix(b"/").map_or((pattern, false), |rest| (rest, true));
        let mut any_folder = !pattern.contains(&b'/');
        let mut parts = Reader { rest: pattern.strip_prefix(b"/").unwrap_or(pattern), fold }.parts();
        // `**/name` says the same as `name`, and is asked faster so
        if let Some([Part::Folders { least: 0 }, second]) = parts.as_deref()
            && !matches!(second, Part::Folders { .. })
        {
            any_folder = true;
            parts = Some(vec![second.clone()]);
        }
        PathRule::of(parts, any_folder, only_folders, fold)
    }

    fn of(parts: Option<Vec<Part>>, any_folder: bool, only_folders: bool, fold: bool) -> PathRule {
        let of_parts = parts.as_deref().unwrap_or_default();
        let starts = of_parts.first().and_then(Part::first_byte);
        let ends = of_parts.last().and_then(Part::last_byte);
        PathRule { parts, any_folder, only_folders, fold, starts, ends }
    }

    pub(crate) fn matches(&self, asked: &Asked<'_>) -> bool {
        let from = if self.any_folder { asked.name } else { asked.path };
        let is = |wanted: Option<u8>, byte: Option<&u8>| {
            let read = |byte: &u8| if self.fold { byte.to_ascii_lowercase() } else { *byte };
            wanted.is_none() || wanted == byte.map(read)
        };
        if (self.only_folders && !asked.is_folder)
            || !is(self.ends, asked.path.last())
            || !is(self.starts, from.first())
        {
            return false;
        }
        match &self.parts {
            None => false,
            Some(parts) if self.any_folder => parts.first().is_some_and(|part| part.matches(asked.name, self.fold)),
            Some(parts) => self.along(parts, asked.path),
        }
    }

    fn along(&self, parts: &[Part], path: &[u8]) -> bool {
        // None when the last part of the path is used up
        let mut left = Some(path);
        let mut at = 0;
        let mut latest: Option<(usize, &[u8])> = None;
        loop {
            let fits = match (parts.get(at), left) {
                (None, None) => return true,
                (Some(_), None) => return false,
                (None, Some(_)) => false,
                (Some(Part::Folders { least }), Some(path)) => {
                    if at + 1 == parts.len() {
                        return true;
                    }
                    let Some(path) = (if *least == 0 { Some(path) } else { below(path).1 }) else { return false };
                    left = Some(path);
                    latest = Some((at + 1, path));
                    true
                }
                (Some(part), Some(path)) => {
                    let (first, rest) = below(path);
                    left = rest;
                    part.matches(first, self.fold)
                }
            };
            if fits {
                at += 1;
                continue;
            }
            // one more folder for the latest `**`
            let Some((after, from)) = latest else { return false };
            let Some(shorter) = below(from).1 else { return false };
            (at, left, latest) = (after, Some(shorter), Some((after, shorter)));
        }
    }
}

/// A pattern that is held against a whole path as one text, in which a `/` is a byte like the others: `*`, `?` and a bracket
/// reach over it. The paths that Git's commands are given are read so (gitglossary(7), "pathspec").
#[derive(Debug, Clone)]
pub(crate) struct TextRule {
    /// None: the pattern cannot be read and matches nothing.
    pieces: Option<Vec<Piece>>,
    fold: bool,
}

impl TextRule {
    /// `fold`: capital letters do not count.
    pub(crate) fn new(pattern: &[u8], fold: bool) -> TextRule {
        TextRule { pieces: Reader { rest: pattern, fold }.pieces(), fold }
    }

    pub(crate) fn matches(&self, path: &[u8]) -> bool {
        self.pieces.as_deref().is_some_and(|pieces| pieces_match(pieces, path, self.fold))
    }
}

/// The first part of a path, and what is below it.
fn below(path: &[u8]) -> (&[u8], Option<&[u8]>) {
    match path.iter().position(|byte| *byte == b'/') {
        Some(slash) => (&path[..slash], Some(&path[slash + 1..])),
        None => (path, None),
    }
}

/// With `fold` the text is made small, not the pattern: a capital letter after a `\` stays one and matches nothing.
fn same(pattern: &[u8], text: &[u8], fold: bool) -> bool {
    if !fold {
        return pattern == text;
    }
    pattern.len() == text.len() && pattern.iter().zip(text).all(|(wanted, byte)| *wanted == byte.to_ascii_lowercase())
}

impl Part {
    fn new(pieces: Vec<Piece>) -> Part {
        let bytes = |pieces: &[Piece]| -> Option<Vec<u8>> { pieces.iter().map(Piece::byte).collect() };
        if let Some(name) = bytes(&pieces) {
            return Part::Name(name);
        }
        if let Some(star) = pieces.iter().position(|piece| matches!(piece, Piece::Many))
            && let (Some(start), Some(end)) = (bytes(&pieces[..star]), bytes(&pieces[star + 1..]))
        {
            return Part::Around(start, end);
        }
        Part::Pieces(pieces)
    }

    fn first_byte(&self) -> Option<u8> {
        match self {
            Part::Name(text) | Part::Around(text, _) => text.first().copied(),
            Part::Pieces(pieces) => pieces.first().and_then(Piece::byte),
            Part::Folders { .. } => None,
        }
    }

    fn last_byte(&self) -> Option<u8> {
        match self {
            Part::Name(text) | Part::Around(_, text) => text.last().copied(),
            Part::Pieces(pieces) => pieces.last().and_then(Piece::byte),
            Part::Folders { .. } => None,
        }
    }

    /// `text`: one part of a path, or its name.
    fn matches(&self, text: &[u8], fold: bool) -> bool {
        match self {
            Part::Name(name) => same(name, text, fold),
            Part::Around(start, end) => {
                text.len() >= start.len() + end.len()
                    && same(end, &text[text.len() - end.len()..], fold)
                    && same(start, &text[..start.len()], fold)
            }
            Part::Pieces(pieces) => pieces_match(pieces, text, fold),
            Part::Folders { .. } => true,
        }
    }
}

fn pieces_match(pieces: &[Piece], text: &[u8], fold: bool) -> bool {
    let (mut at, mut read) = (0, 0);
    // the piece after the latest star, and where the text went on after it
    let mut latest: Option<(usize, usize)> = None;
    loop {
        let fits = match (pieces.get(at), text.get(read)) {
            (None, None) => return true,
            (Some(Piece::Many), _) => {
                at += 1;
                latest = Some((at, read));
                continue;
            }
            (Some(_), None) => return false,
            (None, Some(_)) => false,
            (Some(Piece::One), Some(_)) => true,
            (Some(Piece::Byte(wanted)), Some(byte)) => *wanted == if fold { byte.to_ascii_lowercase() } else { *byte },
            (Some(Piece::Of(accepted)), Some(byte)) => accepted[usize::from(*byte)],
        };
        if fits {
            (at, read) = (at + 1, read + 1);
            continue;
        }
        let Some((after, from)) = latest else { return false };
        (at, read, latest) = (after, from + 1, Some((after, from + 1)));
    }
}

/// Reads a pattern from its start to its end. A method answers None where the pattern cannot be read.
struct Reader<'a> {
    rest: &'a [u8],
    fold: bool,
}

impl Reader<'_> {
    fn next(&mut self) -> Option<u8> {
        let (first, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(*first)
    }

    fn take(&mut self, text: &[u8]) -> bool {
        let rest = self.rest.strip_prefix(text);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn parts(mut self) -> Option<Vec<Part>> {
        let mut parts = Vec::new();
        let mut pieces = Vec::new();
        // whether a `**` that begins here can be a whole part
        let mut at_start = true;
        while let Some(byte) = self.next() {
            let started = std::mem::replace(&mut at_start, false);
            match byte {
                b'/' => {
                    parts.push(Part::new(std::mem::take(&mut pieces)));
                    at_start = true;
                }
                b'*' => {
                    let mut stars = 1;
                    while self.take(b"*") {
                        stars += 1;
                    }
                    if stars == 1 || !started {
                        pieces.push(Piece::Many);
                    } else if self.rest.is_empty() {
                        parts.push(Part::Folders { least: 1 });
                        return Some(parts);
                    } else if self.take(b"/") {
                        parts.push(Part::Folders { least: 0 });
                        at_start = true;
                    } else if self.take(b"\\/") {
                        // (Git leaves out the folders together with the `/` only where that is written plainly)
                        parts.push(Part::Folders { least: 1 });
                        at_start = true;
                    } else {
                        pieces.push(Piece::Many);
                    }
                }
                b'\\' => match self.next()? {
                    b'/' => {
                        parts.push(Part::new(std::mem::take(&mut pieces)));
                        at_start = true;
                    }
                    escaped => pieces.push(Piece::Byte(escaped)),
                },
                b'?' => pieces.push(Piece::One),
                b'[' => pieces.push(Piece::Of(self.bracket()?)),
                _ => pieces.push(Piece::Byte(if self.fold { byte.to_ascii_lowercase() } else { byte })),
            }
        }
        parts.push(Part::new(pieces));
        Some(parts)
    }

    /// The pattern as one text.
    fn pieces(mut self) -> Option<Vec<Piece>> {
        let mut pieces = Vec::new();
        while let Some(byte) = self.next() {
            pieces.push(match byte {
                b'*' => Piece::Many,
                b'?' => Piece::One,
                b'[' => Piece::Of(self.bracket()?),
                b'\\' => Piece::Byte(self.next()?),
                _ => Piece::Byte(if self.fold { byte.to_ascii_lowercase() } else { byte }),
            });
        }
        Some(pieces)
    }

    /// What stands between `[` and its `]`.
    fn bracket(&mut self) -> Option<Box<Bytes>> {
        let negated = self.take(b"!") || self.take(b"^");
        let mut accepted = Box::new([false; 256]);
        // the byte a `-` would make the start of a range
        let mut start: Option<u8> = None;
        let mut first = true;
        loop {
            let byte = self.next()?;
            if byte == b']' && !first {
                break;
            }
            first = false;
            if byte == b'[' && self.rest.first() == Some(&b':') {
                let end = self.rest.iter().position(|byte| *byte == b']')?;
                // (`[:` alone, or without a `:` before the `]`, is two characters of the list)
                if end >= 2 && self.rest[end - 1] == b':' {
                    self.add_class(&mut accepted, end)?;
                    start = None;
                    continue;
                }
            }
            if byte == b'-'
                && let Some(from) = start
                && self.rest.first().is_some_and(|byte| *byte != b']')
            {
                let to = match self.next()? {
                    b'\\' => self.next()?,
                    byte => byte,
                };
                self.add(&mut accepted, |byte| (from..=to).contains(&byte), true);
                start = None;
                continue;
            }
            let single = if byte == b'\\' { self.next()? } else { byte };
            self.add(&mut accepted, |byte| byte == single, false);
            start = Some(single);
        }
        if negated {
            accepted.iter_mut().for_each(|yes| *yes = !*yes);
        }
        Some(accepted)
    }

    /// With `core.ignoreCase` a byte of the path counts as its small letter, and where `both` is set as its capital too:
    /// Git's `[A-C]` then matches `b`, but its `[B]` does not.
    fn add(&self, accepted: &mut Bytes, wanted: impl Fn(u8) -> bool, both: bool) {
        for (byte, yes) in (0..=u8::MAX).zip(accepted.iter_mut()) {
            *yes |= if self.fold {
                wanted(byte.to_ascii_lowercase()) || (both && wanted(byte.to_ascii_uppercase()))
            } else {
                wanted(byte)
            };
        }
    }

    /// The rest begins with `:name:]`, the `]` at `end`.
    fn add_class(&mut self, accepted: &mut Bytes, end: usize) -> Option<()> {
        let holds: fn(&u8) -> bool = match &self.rest[1..end - 1] {
            b"alnum" => u8::is_ascii_alphanumeric,
            b"alpha" => u8::is_ascii_alphabetic,
            b"blank" => |byte| matches!(byte, b' ' | b'\t'),
            b"cntrl" => u8::is_ascii_control,
            b"digit" => u8::is_ascii_digit,
            b"graph" => u8::is_ascii_graphic,
            b"lower" => u8::is_ascii_lowercase,
            b"print" => |byte| matches!(byte, b' '..=b'~'),
            b"punct" => u8::is_ascii_punctuation,
            // (not the vertical tab and the form feed, which C counts among them)
            b"space" => |byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'),
            b"upper" => u8::is_ascii_uppercase,
            b"xdigit" => u8::is_ascii_hexdigit,
            _ => return None,
        };
        self.rest = &self.rest[end + 1..];
        self.add(accepted, |byte| holds(&byte), true);
        Some(())
    }
}
