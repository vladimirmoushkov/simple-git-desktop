//! Reading one file in pieces of whole lines and taking out the lines that match. Memory stays bounded whatever the file
//! holds: a piece is small, and a line longer than [`MAX_LINE`] is not searched (the file is named as not read).

use super::GrepLine;
use super::pattern::{Found, Matcher, Scratch};
use std::io::{ErrorKind, Read};
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

/// A NUL byte this near the start makes a file binary.
const HEAD: usize = 8000;
const PIECE: usize = 256 << 10;
/// The pieces of a file that is in memory already (a blob), so that a long search can be stopped.
const PIECE_IN_MEMORY: usize = 1 << 20;
const MAX_LINE: usize = 64 << 20;
/// Lines longer than this are read one at a time, whatever the number of workers.
const LARGE_LINE: usize = 16 << 20;
/// A buffer that grew beyond this for one long line is given back.
const KEPT_BUFFER: usize = 4 << 20;

pub(super) struct Scan<'a> {
    pub(super) matcher: &'a Matcher,
    /// Lines of the file at most.
    pub(super) per_file: usize,
    /// Bytes of a line to keep.
    pub(super) width: usize,
    pub(super) stop: &'a dyn Fn() -> bool,
    /// Held while something large is in memory.
    pub(super) large: &'a Mutex<()>,
    /// Asked at the first match: whether the file is binary, given whether it has a NUL near its start.
    pub(super) is_binary: &'a mut dyn FnMut(bool) -> Result<bool, String>,
    pub(super) nul_near_start: bool,
    /// Lines before the piece that is searched.
    pub(super) number: u64,
    pub(super) lines: Vec<GrepLine>,
    pub(super) binary: bool,
    /// There are more matching lines than were taken.
    pub(super) cut: bool,
    pub(super) done: bool,
    scratch: Scratch,
}

impl<'a> Scan<'a> {
    pub(super) fn new(
        matcher: &'a Matcher,
        per_file: usize,
        width: usize,
        stop: &'a dyn Fn() -> bool,
        large: &'a Mutex<()>,
        is_binary: &'a mut dyn FnMut(bool) -> Result<bool, String>,
    ) -> Scan<'a> {
        Scan {
            matcher,
            per_file,
            width,
            stop,
            large,
            is_binary,
            nul_near_start: false,
            number: 0,
            lines: Vec::new(),
            binary: false,
            cut: false,
            done: false,
            scratch: Scratch::default(),
        }
    }

    /// A file in memory.
    pub(super) fn bytes(&mut self, data: &[u8]) -> Result<(), String> {
        self.nul_near_start = memchr::memchr(0, &data[..data.len().min(HEAD)]).is_some();
        let mut from = 0;
        while from < data.len() && !self.done && !(self.stop)() {
            let mut to = from.saturating_add(PIECE_IN_MEMORY);
            to = match data.get(to..) {
                Some(rest) => memchr::memchr(b'\n', rest).map_or(data.len(), |at| to + at + 1),
                None => data.len(),
            };
            self.piece(&data[from..to])?;
            from = to;
        }
        Ok(())
    }

    /// A file read as it is searched; `buffer` is used again for the next one.
    /// `length`: what the file had when it was opened. A small file that gives just as much is at its end, as Git takes it;
    /// it is not asked once more.
    pub(super) fn read(&mut self, file: &mut impl Read, length: u64, buffer: &mut Vec<u8>) -> Result<(), String> {
        let searched = self.read_pieces(file, length, buffer);
        if buffer.len() > KEPT_BUFFER {
            buffer.truncate(PIECE);
            buffer.shrink_to(PIECE);
        }
        searched
    }

    fn read_pieces(&mut self, file: &mut impl Read, length: u64, buffer: &mut Vec<u8>) -> Result<(), String> {
        let mut filled = 0;
        let mut first = true;
        let mut alone = None;
        loop {
            if filled >= LARGE_LINE && alone.is_none() {
                alone = Some(self.large.lock().unwrap_or_else(PoisonError::into_inner));
            }
            if buffer.len() < filled + PIECE {
                buffer.resize(filled + PIECE, 0);
            }
            let kept = filled;
            let mut ended = false;
            while filled < buffer.len() {
                match file.read(&mut buffer[filled..]) {
                    Ok(0) => {
                        ended = true;
                        break;
                    }
                    Ok(read) => {
                        filled += read;
                        if first && filled as u64 == length {
                            ended = true;
                            break;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
            if first {
                self.nul_near_start = memchr::memchr(0, &buffer[..filled.min(HEAD)]).is_some();
                first = false;
            }
            // (what was kept from the piece before has no line feed)
            let whole = if ended {
                filled
            } else {
                match memchr::memrchr(b'\n', &buffer[kept..filled]) {
                    Some(at) => kept + at + 1,
                    None if filled >= MAX_LINE => return Err("a line is longer than 64 MB".to_string()),
                    None if (self.stop)() => return Ok(()),
                    None => continue,
                }
            };
            self.piece(&buffer[..whole])?;
            if ended || self.done || (self.stop)() {
                return Ok(());
            }
            buffer.copy_within(whole..filled, 0);
            filled -= whole;
        }
    }

    /// Lines of a file in order: each ends with a line feed, but the last of the file need not.
    fn piece(&mut self, piece: &[u8]) -> Result<(), String> {
        let at_once = self.matcher.bytes_at_once();
        let (mut from, mut counted, mut to) = (0, 0, 0);
        while from < piece.len() {
            if from >= to {
                to = whole_lines(piece, from, at_once);
            }
            // The next line that may match, and where the finder found something in it.
            let (start, end, first) = if to - from > at_once {
                (from, to - usize::from(piece[..to].ends_with(b"\n")), None)
            } else {
                match self.matcher.candidate(&piece[..to], from) {
                    // (after the last line feed there is no line)
                    Some(at) if at < to || !piece[..to].ends_with(b"\n") => {
                        let start = memchr::memrchr(b'\n', &piece[from..at]).map_or(from, |found| from + found + 1);
                        let end = memchr::memchr(b'\n', &piece[at..to]).map_or(to, |found| at + found);
                        (start, end, Some(at - start))
                    }
                    _ => (to, to, None),
                }
            };
            if self.scratch.worked(self.matcher.work_of(end - from), self.stop) {
                break;
            }
            if start >= to {
                from = to;
                continue;
            }
            let line_bytes = &piece[start..end];
            if let Some(found) = self.matcher.judge(line_bytes, first, self.width, &mut self.scratch, self.stop) {
                if self.lines.is_empty() && !self.binary && (self.is_binary)(self.nul_near_start)? {
                    self.binary = true;
                    self.done = true;
                    return Ok(());
                }
                if self.lines.len() >= self.per_file {
                    self.cut = true;
                    self.done = true;
                    return Ok(());
                }
                self.number += newlines(&piece[counted..start]);
                counted = start;
                self.lines.push(line(self.number + 1, &piece[start..end], found, self.width));
            }
            from = end + 1;
        }
        self.number += newlines(&piece[counted..]);
        Ok(())
    }
}

/// The end of the whole lines from `from` on that are no longer than `at_once` together, and of one line at least.
fn whole_lines(piece: &[u8], from: usize, at_once: usize) -> usize {
    let Some(most) = piece.get(from..from.saturating_add(at_once)).filter(|most| from + most.len() < piece.len())
    else {
        return piece.len();
    };
    match memchr::memrchr(b'\n', most) {
        Some(at) => from + at + 1,
        None => memchr::memchr(b'\n', &piece[from + most.len()..]).map_or(piece.len(), |at| from + most.len() + at + 1),
    }
}

fn newlines(bytes: &[u8]) -> u64 {
    memchr::memchr_iter(b'\n', bytes).count() as u64
}

/// The line as it is told: at most `width` bytes of it around the first match, as text.
fn line(number: u64, bytes: &[u8], found: Found, width: usize) -> GrepLine {
    // Not in the middle of a character. (Bytes that are no text can all look like the inside of one: three at most are.)
    let inside = |at: usize| at < bytes.len() && bytes[at] & 0xC0 == 0x80;
    let begins = |at: usize| (0..4).map(|back| at.saturating_sub(back)).find(|&at| !inside(at)).unwrap_or(at);
    let (mut from, mut to) = (0, bytes.len());
    if bytes.len() > width {
        from = begins(found.column.saturating_sub(width / 4).min(bytes.len() - width));
        to = begins(from.saturating_add(width).min(bytes.len())).max(from);
    }
    let Found { column, mut marks } = found;
    // (those in the part that is told, as places in that part)
    marks.retain(|mark| mark.end > from && mark.start < to);
    for mark in &mut marks {
        *mark = mark.start.max(from) - from..mark.end.min(to) - from;
    }
    // A part that is text is taken as it is, and its places stay.
    let told = &bytes[from..to];
    let between_characters =
        |text: &str, mark: &Range<usize>| text.is_char_boundary(mark.start) && text.is_char_boundary(mark.end);
    let text = match std::str::from_utf8(told) {
        Ok(text) if marks.iter().all(|mark| between_characters(text, mark)) => text.to_owned(),
        _ => replaced(told, &mut marks),
    };
    GrepLine { number, column: column as u64 + 1, text, marks, starts_later: from > 0, ends_earlier: to < bytes.len() }
}

/// `bytes` as text, with what is none replaced piece by piece between the marks, which move along.
fn replaced(bytes: &[u8], marks: &mut [Range<usize>]) -> String {
    let mut text = String::new();
    let mut at = 0;
    for mark in marks {
        text.push_str(&String::from_utf8_lossy(&bytes[at..mark.start]));
        let begin = text.len();
        text.push_str(&String::from_utf8_lossy(&bytes[mark.start..mark.end]));
        at = mark.end;
        *mark = begin..text.len();
    }
    text.push_str(&String::from_utf8_lossy(&bytes[at..]));
    text
}
