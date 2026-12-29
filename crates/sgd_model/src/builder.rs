//! Turns the aligned rows into display rows. C#: `ComparisonBuilder` (same pairing, block starts, unified ordering and
//! intra-line differences).

use std::time::Instant;

use sgd_core::{PatchLine, PatchLineKind};

use crate::align::{Aligned, align};
use crate::document::{
    Document, FILLER, FLAG_ASCII, FLAG_CR, FileHeader, MAX_ESTIMATED_BYTES, NO_NEWLINE_NOTE, RowKind, Span, Status,
    TAB_SIZE,
};
use crate::inline::{INLINE_SIMILARITY, InlineScratch};

/// Drops the patch marker and a trailing CR (CRLF files), and expands tabs to fixed stops so columns are uniform.
/// Appends to `out` and returns whether a CR was dropped.
fn expand(patch_text: &str, out: &mut String) -> bool {
    out.clear();
    if patch_text.len() <= 1 {
        return false;
    }
    let mut body = patch_text.get(1..).unwrap_or("");
    let carriage_return = body.ends_with('\r');
    if carriage_return {
        body = &body[..body.len() - 1];
    }
    if !body.contains('\t') {
        out.push_str(body);
    } else {
        let mut column = 0;
        for c in body.chars() {
            if c == '\t' {
                let pad = TAB_SIZE - column % TAB_SIZE;
                for _ in 0..pad {
                    out.push(' ');
                }
                column += pad;
            } else {
                out.push(c);
                column += 1;
            }
        }
    }
    carriage_return
}

fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (b' '..=b'~').contains(&b))
}

/// What the builder knows about one side of a changed row before it is recorded.
#[derive(Default)]
struct Side {
    text: String,
    cr: bool,
    spans: Vec<Span>,
    note: Option<&'static str>,
}

struct Builder {
    doc: Document,
    row_limit: usize,
    unified_before: Vec<u32>,
    unified_after: Vec<u32>,
    in_run: bool,
    /// This part of the patch is of a link.
    in_link: bool,
    too_large: bool,
    scratch: InlineScratch,
    old: Side,
    new: Side,
    old_chars: Vec<char>,
    new_chars: Vec<char>,
    char_bytes: Vec<u32>,
}

impl Builder {
    fn flush_unified_run(&mut self) {
        if !self.in_run {
            return;
        }
        if self.unified_before.len() + self.unified_after.len() > 0 {
            self.doc.unified_blocks.push(self.doc.unified.len() as u32);
        }
        let changed = self.unified_before.len() + self.unified_after.len();
        self.doc.unified.append(&mut self.unified_before);
        self.doc.unified.append(&mut self.unified_after);
        self.doc.estimated_bytes += 32 * changed as u64;
        self.in_run = false;
    }

    fn add_both(&mut self, id: u32) {
        self.doc.before.push(id);
        self.doc.after.push(id);
        self.doc.unified.push(id);
        self.doc.estimated_bytes += 48;
    }

    /// Records one source row. Returns its id, or `None` when the document passed its bound.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        text: &str,
        kind: RowKind,
        old_line: u32,
        new_line: u32,
        cr: bool,
        spans: &[Span],
        note: Option<&str>,
    ) -> Option<u32> {
        let doc = &mut self.doc;
        let id = doc.kind.len();
        if id >= self.row_limit || doc.estimated_bytes > MAX_ESTIMATED_BYTES {
            self.too_large = true;
            return None;
        }
        let ascii = is_printable_ascii(text);
        let columns = if ascii { text.len() as u32 } else { doc.index_line(id as u32, text) };
        doc.text_start.push(doc.text.len() as u32);
        doc.text_len.push(text.len() as u32);
        doc.text.push_str(text);
        doc.kind.push(kind);
        doc.old_line.push(old_line);
        doc.new_line.push(new_line);
        doc.flags.push(if cr { FLAG_CR } else { 0 } | if ascii { FLAG_ASCII } else { 0 });
        doc.span_start.push(doc.spans.len() as u32);
        doc.span_len.push(spans.len() as u32);
        doc.spans.extend_from_slice(spans);
        let note_index = match note {
            None => 0,
            Some(note) => match doc.notes.iter().position(|n| n == note) {
                Some(position) => position + 1,
                None => {
                    doc.notes.push(note.to_string());
                    doc.notes.len()
                }
            },
        };
        doc.note.push(note_index as u8);
        doc.columns.push(columns);
        if old_line > 0 && kind != RowKind::Note {
            doc.old_side.push(id as u32);
        }
        if new_line > 0 {
            doc.new_side.push(id as u32);
        }
        if kind != RowKind::Note {
            doc.max_columns = doc.max_columns.max(columns);
        }
        let number = if kind == RowKind::Note { 0 } else { old_line.max(new_line) };
        doc.max_line_number = doc.max_line_number.max(number);
        doc.estimated_bytes += 120 + text.len() as u64 * 2;
        Some(id as u32)
    }

    fn kind_of(line: &PatchLine) -> RowKind {
        match line.kind {
            PatchLineKind::Added => RowKind::Added,
            PatchLineKind::Removed => RowKind::Removed,
            _ => RowKind::Context,
        }
    }

    /// Returns false when the document passed its bound.
    fn add(&mut self, row: Aligned<'_>) -> bool {
        if let Some(header) = row.header_line {
            self.in_link &= !header.starts_with("diff --git ");
            self.in_link |= FileHeader::names_a_link(header);
            self.doc.header.apply(header);
        }
        if let Some(message) = row.message
            && self.doc.message.is_none()
        {
            self.doc.message = Some(message.to_string());
        }
        if row.header_line.is_some() || row.message.is_some() {
            return true;
        }

        if let Some(note) = row.note {
            self.flush_unified_run();
            let text = if row.hidden_lines > 0 {
                format!(
                    "{} unchanged line{}",
                    group_thousands(row.hidden_lines),
                    if row.hidden_lines == 1 { "" } else { "s" }
                )
            } else {
                note.to_string()
            };
            let Some(id) = self.record(&text, RowKind::Note, row.hidden_lines, 0, false, &[], None) else {
                return false;
            };
            self.doc.split_bands.push(self.doc.before.len() as u32);
            self.doc.unified_bands.push(self.doc.unified.len() as u32);
            self.doc.estimated_bytes += 8;
            self.add_both(id);
            return true;
        }

        if let Some(context) = row.before.filter(|line| line.kind == PatchLineKind::Context) {
            self.flush_unified_run();
            let mut text = std::mem::take(&mut self.old.text);
            let cr = expand(&context.text, &mut text);
            let id = self.record(
                &text,
                RowKind::Context,
                context.old_line.unwrap_or(0),
                context.new_line.unwrap_or(0),
                cr,
                &[],
                None,
            );
            self.old.text = text;
            let Some(id) = id else { return false };
            self.add_both(id);
            return true;
        }

        if row.block_start {
            self.flush_unified_run();
        }
        let block_start = !self.in_run;
        self.in_run = true;

        let mut old = std::mem::take(&mut self.old);
        let mut new = std::mem::take(&mut self.new);
        old.cr = false;
        new.cr = false;
        old.spans.clear();
        new.spans.clear();
        old.note = None;
        new.note = None;
        old.text.clear();
        new.text.clear();
        if let Some(line) = row.before {
            old.cr = expand(&line.text, &mut old.text);
        }
        if let Some(line) = row.after {
            new.cr = expand(&line.text, &mut new.text);
        }

        let paired = matches!(row.before, Some(l) if l.kind == PatchLineKind::Removed)
            && matches!(row.after, Some(l) if l.kind == PatchLineKind::Added);
        if paired {
            self.inline_difference(&old.text, &new.text, &mut old.spans, &mut new.spans);
        }

        // A symbolic link's target never ends in a line terminator: saying so on every retarget is noise.
        let (mut before_no_newline, mut after_no_newline) = (row.before_no_newline, row.after_no_newline);
        if self.in_link {
            before_no_newline = false;
            after_no_newline = false;
        }
        if paired && old.text == new.text {
            // The shown text is identical: only the line ending (or tabs versus spaces) differs. Say which. A line that
            // lost or gained its terminator says so on the side without one, not "CRLF → LF".
            if before_no_newline != after_no_newline {
                if before_no_newline {
                    old.note = Some(NO_NEWLINE_NOTE);
                    old.spans.clear();
                } else {
                    new.note = Some(NO_NEWLINE_NOTE);
                    new.spans.clear();
                }
            } else {
                let raw_old = row.before.unwrap().text.get(1..).unwrap_or("").trim_end_matches('\r');
                let raw_new = row.after.unwrap().text.get(1..).unwrap_or("").trim_end_matches('\r');
                let note = if raw_old != raw_new {
                    "tabs ⇄ spaces"
                } else if old.cr != new.cr {
                    if new.cr { "LF → CRLF" } else { "CRLF → LF" }
                } else {
                    "line ending"
                };
                old.note = Some(note);
                new.note = Some(note);
                old.spans.clear();
                new.spans.clear();
            }
        }
        // A changed last line without a terminator carries the note on its side, beside any marked words.
        if before_no_newline && row.before.is_some() && old.note.is_none() {
            old.note = Some(NO_NEWLINE_NOTE);
        }
        if after_no_newline && row.after.is_some() && new.note.is_none() {
            new.note = Some(NO_NEWLINE_NOTE);
        }

        let old_id = match row.before {
            Some(line) => {
                let id = self.record(
                    &old.text,
                    Self::kind_of(line),
                    line.old_line.unwrap_or(0),
                    line.new_line.unwrap_or(0),
                    old.cr,
                    &old.spans,
                    old.note,
                );
                if id.is_none() {
                    self.old = old;
                    self.new = new;
                    return false;
                }
                id.unwrap()
            }
            None => FILLER,
        };
        let new_id = match row.after {
            Some(line) => {
                let id = self.record(
                    &new.text,
                    Self::kind_of(line),
                    line.old_line.unwrap_or(0),
                    line.new_line.unwrap_or(0),
                    new.cr,
                    &new.spans,
                    new.note,
                );
                if id.is_none() {
                    self.old = old;
                    self.new = new;
                    return false;
                }
                id.unwrap()
            }
            None => FILLER,
        };
        self.old = old;
        self.new = new;

        self.doc.before.push(old_id);
        self.doc.after.push(new_id);
        if block_start {
            self.doc.split_blocks.push(self.doc.before.len() as u32 - 1);
        }
        if old_id != FILLER && self.doc.kind[old_id as usize] != RowKind::Context {
            self.unified_before.push(old_id);
            self.doc.removals += 1;
        }
        if new_id != FILLER && self.doc.kind[new_id as usize] != RowKind::Context {
            self.unified_after.push(new_id);
            self.doc.additions += 1;
        }
        true
    }

    /// Inline spans of a replaced pair, as byte ranges of each text.
    fn inline_difference(&mut self, old: &str, new: &str, old_spans: &mut Vec<Span>, new_spans: &mut Vec<Span>) {
        if old.is_ascii() && new.is_ascii() {
            // Bytes are chars: no conversion either way.
            self.old_chars.clear();
            self.old_chars.extend(old.bytes().map(char::from));
            self.new_chars.clear();
            self.new_chars.extend(new.bytes().map(char::from));
            self.scratch.difference(&self.old_chars, &self.new_chars, INLINE_SIMILARITY);
            old_spans.extend(self.scratch.before_spans.iter().map(|&(s, l)| Span { start: s as u32, len: l as u32 }));
            new_spans.extend(self.scratch.after_spans.iter().map(|&(s, l)| Span { start: s as u32, len: l as u32 }));
            return;
        }
        self.old_chars.clear();
        self.old_chars.extend(old.chars());
        self.new_chars.clear();
        self.new_chars.extend(new.chars());
        self.scratch.difference(&self.old_chars, &self.new_chars, INLINE_SIMILARITY);
        let to_bytes = |text: &str, chars: &[(usize, usize)], table: &mut Vec<u32>, out: &mut Vec<Span>| {
            if chars.is_empty() {
                return;
            }
            table.clear();
            let mut offset = 0u32;
            for c in text.chars() {
                table.push(offset);
                offset += c.len_utf8() as u32;
            }
            table.push(offset);
            for &(start, len) in chars {
                out.push(Span { start: table[start], len: table[start + len] - table[start] });
            }
        };
        to_bytes(old, &self.scratch.before_spans, &mut self.char_bytes, old_spans);
        to_bytes(new, &self.scratch.after_spans, &mut self.char_bytes, new_spans);
    }
}

/// 1234 → "1,234" (C#'s `N0` in the invariant culture).
fn group_thousands(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Document {
    /// Builds the comparison of `patch` (C#: `ComparisonBuilder.BuildAsync`). Past `row_limit` code lines or the
    /// estimated memory bound, the status is `TooLarge` and no rows are kept.
    pub fn build(patch: &[PatchLine], row_limit: usize) -> Document {
        let started = Instant::now();
        let mut builder = Builder {
            doc: Document::default(),
            row_limit,
            unified_before: Vec::new(),
            unified_after: Vec::new(),
            in_run: false,
            in_link: false,
            too_large: false,
            scratch: InlineScratch::default(),
            old: Side::default(),
            new: Side::default(),
            old_chars: Vec::new(),
            new_chars: Vec::new(),
            char_bytes: Vec::new(),
        };
        // About a third of the patch's lines are text we keep; a rough start avoids most growth copies.
        builder.doc.text.reserve(patch.iter().map(|l| l.text.len()).sum::<usize>() / 2);
        align(patch, |row| builder.add(row));
        if builder.too_large {
            let mut doc = Document {
                header: std::mem::take(&mut builder.doc.header),
                message: builder.doc.message.take(),
                status: Some(Status::TooLarge),
                ..Default::default()
            };
            doc.build_ms = started.elapsed().as_secs_f64() * 1000.0;
            return doc;
        }
        builder.flush_unified_run();
        let mut doc = builder.doc;
        doc.status = Some(Status::Complete);
        doc.build_ms = started.elapsed().as_secs_f64() * 1000.0;
        doc.text.shrink_to_fit();
        doc
    }
}
