//! How alike two files are, on the scale Git shows as `similarity index 87%`.
//!
//! The number has to be Git's own, not merely a sensible one: it is printed, and it decides whether a deleted and a
//! created file are shown as one renamed file. Git documents neither the unit of comparison nor the rounding; the rules
//! here were found by running it, except how a piece is numbered: the formula and its constants are Git's, since any other
//! gives other percentages. `tests/native_rename_scores.rs` holds them against the real program:
//!
//! - Files are compared as heaps of pieces, whatever their order. A piece is a line with its end, or 64 bytes of a
//!   longer line. In a text the CR of a CRLF is as good as not there. What is text the file's attributes say, or else a
//!   NUL near its start.
//! - Pieces are told apart by a number below [`CLASSES`] only. Two pieces with the same number count as equal, which
//!   shows in files of a hundred thousand different lines, so the numbering is part of the rules.
//! - What the two heaps share, in bytes, is set against the size of the larger file.

use crate::native_diff_drivers::ContentRule;
use std::cell::LazyCell;

/// The score of two files with the same content.
pub(crate) const MAX_SCORE: u64 = 60_000;
/// Two files less alike than this are not a rename (Git's 50 %).
pub(crate) const MINIMUM_SCORE: u64 = 30_000;

/// How many different pieces can be told apart.
const CLASSES: usize = 107_927;

const LONGEST_PIECE: usize = 64;

/// A NUL among this many first bytes makes a file binary.
const TEXT_PROBE: usize = 8_000;

/// The score of a file `src` that became `dst`; 0 when their sizes alone rule a rename out.
pub(super) fn score(src: Content, dst: Content) -> u64 {
    if !sizes_allow_a_rename(src.bytes.len() as u64, dst.bytes.len() as u64) {
        return 0;
    }
    Stock::of(src).score(dst)
}

/// A file's bytes, and what decides whether they are text.
#[derive(Clone, Copy)]
pub(crate) struct Content<'a> {
    pub bytes: &'a [u8],
    /// Asked at most once, and only when it makes a difference: when a line ends in CRLF.
    pub rule: &'a dyn Fn() -> ContentRule,
}

impl Content<'_> {
    fn is_text(&self) -> bool {
        match (self.rule)() {
            ContentRule::Text => true,
            ContentRule::Binary => false,
            ContentRule::Look => !self.bytes[..self.bytes.len().min(TEXT_PROBE)].contains(&0),
        }
    }
}

/// The old one of two files, as the bytes it has of every class. The new one draws from it: what can be drawn is shared.
pub(crate) struct Stock {
    classes: ByClass,
    size: u64,
}

impl Stock {
    pub(crate) fn of(old: Content) -> Stock {
        let mut classes = ByClass::default();
        classes.make_ready_for(old.bytes.len());
        for_each_piece(old, |class, bytes| classes.add(class, bytes));
        Stock { classes, size: old.bytes.len() as u64 }
    }

    /// The score of the file `new` (the sizes are not looked at again).
    pub(crate) fn score(mut self, new: Content) -> u64 {
        let mut shared = 0;
        for_each_piece(new, |class, bytes| {
            if let Some(left) = self.classes.get_mut(class) {
                let drawn = bytes.min(*left);
                *left -= drawn;
                shared += u64::from(drawn);
            }
        });
        score_of_shared(shared, self.size, new.bytes.len() as u64)
    }
}

/// A number for each class of pieces that a file has.
///
/// Most files have a few dozen classes of the hundred thousand there could be, and most changes a few files: a table of all
/// classes would cost more to make than the comparison. So the table has room for about twice what the file has, and a
/// class is looked for from the place its low bits name. With the full number of places each class has its own.
#[derive(Default)]
pub(crate) struct ByClass {
    /// Always a power of two of them.
    places: Vec<Place>,
    used: usize,
}

#[derive(Clone, Copy)]
struct Place {
    /// [`NO_CLASS`] in a free place.
    class: u32,
    number: u32,
}

const NO_CLASS: u32 = u32::MAX;
const FREE: Place = Place { class: NO_CLASS, number: 0 };

const FEWEST_PLACES: usize = 32;
const MOST_PLACES: usize = CLASSES.next_power_of_two();

impl ByClass {
    /// A table that need not grow for up to `classes` classes.
    pub(crate) fn with_room_for(classes: usize) -> ByClass {
        let mut table = ByClass::default();
        table.empty_with((classes.min(CLASSES) * 2).next_power_of_two());
        table
    }

    /// Empties the table, and gives it the room that a file of `size` bytes with lines of ordinary length needs. The work
    /// is in proportion to that file, not to the largest one before it.
    pub(crate) fn make_ready_for(&mut self, size: usize) {
        self.empty_with((size / 12).next_power_of_two());
    }

    fn empty_with(&mut self, places: usize) {
        self.places.clear();
        self.places.resize(places.clamp(FEWEST_PLACES, MOST_PLACES), FREE);
        self.used = 0;
    }

    /// The place of `class`, or the free one where it belongs. (There is always a free one, or a place for each class.)
    fn find(&self, class: u32) -> usize {
        let last = self.places.len() - 1;
        let mut at = class as usize & last;
        while self.places[at].class != class && self.places[at].class != NO_CLASS {
            at = (at + 1) & last;
        }
        at
    }

    /// The number of `class`, which is 0 when it is new.
    pub(crate) fn entry(&mut self, class: u32) -> &mut u32 {
        let mut at = self.find(class);
        if self.places[at].class == NO_CLASS {
            if (self.used + 1) * 2 > self.places.len() && self.places.len() < MOST_PLACES {
                self.grow();
                at = self.find(class);
            }
            self.places[at].class = class;
            self.used += 1;
        }
        &mut self.places[at].number
    }

    /// (a file of more than 4 GiB that is one line over and over is counted as if it had no more)
    pub(crate) fn add(&mut self, class: u32, number: u32) {
        let entry = self.entry(class);
        *entry = entry.saturating_add(number);
    }

    pub(crate) fn get_mut(&mut self, class: u32) -> Option<&mut u32> {
        let at = self.find(class);
        let place = &mut self.places[at];
        (place.class == class).then_some(&mut place.number)
    }

    pub(crate) fn get(&self, class: u32) -> Option<u32> {
        let place = self.places[self.find(class)];
        (place.class == class).then_some(place.number)
    }

    /// Every class that is there, with its number.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.places.iter().filter(|place| place.class != NO_CLASS).map(|place| (place.class, place.number))
    }

    fn grow(&mut self) {
        let before = std::mem::take(&mut self.places);
        self.empty_with(before.len() * 4);
        for place in before.into_iter().filter(|place| place.class != NO_CLASS) {
            let at = self.find(place.class);
            self.places[at] = place;
            self.used += 1;
        }
    }
}

/// The percentage shown for `score`; rounded down, so that only equal files are 100 % alike.
pub(crate) fn percent(score: u64) -> u64 {
    score * 100 / MAX_SCORE
}

/// Even if the smaller file were part of the larger one, it has to be half of it. (An empty file never qualifies.)
pub(crate) fn sizes_allow_a_rename(one: u64, other: u64) -> bool {
    let (smaller, larger) = (one.min(other), one.max(other));
    smaller > 0 && smaller >= larger - smaller
}

/// The score of two files that have `shared` bytes in common.
pub(crate) fn score_of_shared(shared: u64, one: u64, other: u64) -> u64 {
    match one.max(other) {
        0 => 0,
        larger => shared * MAX_SCORE / larger,
    }
}

/// Calls `visit` with the class and the weight in bytes of every piece of `content`.
pub(crate) fn for_each_piece(content: Content, mut visit: impl FnMut(u32, u32)) {
    let is_text = LazyCell::new(|| content.is_text());
    for line in content.bytes.split_inclusive(|byte| *byte == b'\n') {
        let (body, end) = match line {
            [body @ .., b'\r', b'\n'] if *is_text => (body, &b"\n"[..]),
            [body @ .., b'\n'] => (body, &b"\n"[..]),
            body => (body, &b""[..]),
        };
        // The line end belongs to the last piece, and is one of its own when the pieces before it are full.
        let (full, rest) = body.as_chunks::<LONGEST_PIECE>();
        for piece in full {
            visit(class_of(piece, b""), LONGEST_PIECE as u32);
        }
        if rest.len() + end.len() > 0 {
            visit(class_of(rest, end), (rest.len() + end.len()) as u32);
        }
    }
}

/// The class of the piece `body` + `end`.
fn class_of(body: &[u8], end: &[u8]) -> u32 {
    const UPPER: u64 = 0xFFFF_FFFF_0000_0000;
    let mixed = body.iter().chain(end).fold(0_u64, |mixed, byte| {
        let turned = mixed.rotate_left(7);
        // (the byte goes into the lower half; what overflows there is lost, not carried into the upper one)
        (turned & UPPER) | u64::from((turned as u32).wrapping_add(u32::from(*byte)))
    });
    let (lower, upper) = (mixed as u32, (mixed >> 32) as u32);
    lower.wrapping_add(upper.wrapping_mul(0x61)) % CLASSES as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_look(bytes: &[u8]) -> Content<'_> {
        Content { bytes, rule: &|| ContentRule::Look }
    }

    fn score(src: &[u8], dst: &[u8]) -> u64 {
        super::score(by_look(src), by_look(dst))
    }

    fn pieces(bytes: &[u8]) -> Vec<u32> {
        let mut weights = Vec::new();
        for_each_piece(by_look(bytes), |_, bytes| weights.push(bytes));
        weights
    }

    #[test]
    fn a_piece_ends_with_its_line_or_after_64_bytes() {
        assert!(pieces(b"").is_empty());
        assert_eq!(pieces(b"\n\nab\nc"), [1, 1, 3, 1]);
        for (length, expected) in [(63, vec![64]), (64, vec![64, 1]), (65, vec![64, 2]), (128, vec![64, 64, 1])] {
            let line = "x".repeat(length);
            assert_eq!(pieces(format!("{line}\n").as_bytes()), expected, "{length}");
            assert_eq!(pieces(format!("{line}\r\n").as_bytes()), expected, "{length}, CRLF");
        }
        assert_eq!(pieces(b"a\r\nb\r"), [2, 2]);
        assert_eq!(pieces(b"\0a\r\nb"), [4, 1]);
    }

    #[test]
    fn the_borders_of_a_score() {
        assert_eq!(score(b"", b""), 0);
        assert_eq!(score(b"a\n", b""), 0);
        assert_eq!(score(b"", b"a\n"), 0);
        assert_eq!(score(b"a\nb\n", b"b\na\n"), MAX_SCORE);
        assert_eq!(score(b"a\nb\n", b"a\n"), MINIMUM_SCORE);
        assert_eq!(score(b"a\nb\nc", b"a\n"), 0);
        assert_eq!(percent(MAX_SCORE), 100);
        assert_eq!(percent(MAX_SCORE - 1), 99);
    }

    /// Whatever its size at the start, the table holds what was put into it, up to every class there is.
    #[test]
    fn a_table_grows_with_what_is_put_into_it() {
        for (size, step) in [(0, 1), (0, 64), (500_000, 7), (usize::MAX / 2, 1)] {
            let mut table = ByClass::default();
            table.make_ready_for(9_999);
            table.add(5, 5);
            table.make_ready_for(size);
            let classes: Vec<u32> = (0..CLASSES as u32).step_by(step).collect();
            for class in &classes {
                table.add(*class, 1);
                table.add(*class, *class);
            }
            assert!(classes.iter().all(|class| table.get(*class) == Some(class + 1)), "{size} {step}");
            assert_eq!(table.iter().count(), classes.len());
            assert_eq!(table.get(5).is_some(), step == 1);
        }
    }

    #[test]
    fn the_rule_is_asked_once_and_only_for_a_crlf() {
        let asked = std::cell::Cell::new(0);
        let weights = |bytes: &[u8], rule: ContentRule| {
            let mut weights = Vec::new();
            let rule = || {
                asked.set(asked.get() + 1);
                rule
            };
            for_each_piece(Content { bytes, rule: &rule }, |_, bytes| weights.push(bytes));
            (weights, asked.take())
        };
        assert_eq!(weights(b"a\nb\r", ContentRule::Text), (vec![2, 2], 0));
        assert_eq!(weights(b"\0\r\nb\r\n", ContentRule::Text), (vec![2, 2], 1));
        assert_eq!(weights(b"a\r\nb\r\n", ContentRule::Binary), (vec![3, 3], 1));
        assert_eq!(weights(b"\0\r\nb\r\n", ContentRule::Look), (vec![3, 3], 1));
    }
}
