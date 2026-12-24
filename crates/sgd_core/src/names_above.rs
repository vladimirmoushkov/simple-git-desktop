//! Which line of a file stands after the second `@@` of a hunk: the nearest one above the hunk that names a place. The
//! cases, held against Git, are in `tests/native_sheet_hunk_header.rs`.

use crate::hunk_name::shown_name;
use std::io::BufRead;

/// Reads a file once from its beginning, as far as the hunks reach, and keeps the last name it came by. A search upward
/// from each hunk would read a file without any name again for every hunk.
pub(crate) struct NamesAbove<'t> {
    unread: &'t [u8],
    /// The number of the line that `unread` begins with, from 1.
    line: i64,
    name: &'t [u8],
}

impl<'t> NamesAbove<'t> {
    pub(crate) fn new(text: &'t [u8]) -> NamesAbove<'t> {
        NamesAbove { unread: text, line: 1, name: b"" }
    }

    /// What to show for a hunk that begins with line `first`, or nothing. The hunks have to be asked for from the top of
    /// the file down.
    pub(crate) fn above(&mut self, first: i64) -> &'t [u8] {
        while self.line < first && !self.unread.is_empty() {
            let line = self.unread;
            // (reading from memory does not fail; this is the standard library's fast search for a byte)
            let length = self.unread.skip_until(b'\n').unwrap_or(line.len());
            self.name = shown_name(&line[..length]).unwrap_or(self.name);
            self.line += 1;
        }
        self.name
    }
}
