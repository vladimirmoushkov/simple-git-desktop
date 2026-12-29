//! The comparison document. C#: `ComparisonDocument`, `DiffRow`, `FileHeader`.
//!
//! Every code line (and every collapsed-context note) is one *source row*, stored once in parallel arrays over a
//! single text buffer. The Split panes and the Unified list hold `u32` references to source rows (`FILLER` for the
//! empty side of an aligned change), so a 60,000-line rewrite costs a few megabytes and builds in milliseconds.

use std::ops::Range;

/// Tabs expand to stops of this many columns.
pub const TAB_SIZE: usize = 4;

/// The tag on a changed last line that has no line terminator on its side (Git's own wording).
pub const NO_NEWLINE_NOTE: &str = "No newline at end of file";

/// Code lines kept for one comparison (C#: `MaxSourceRows`).
pub const MAX_SOURCE_ROWS: usize = 500_000;

/// Estimated memory for one comparison's rows (C#: `MaxEstimatedBytes`).
pub const MAX_ESTIMATED_BYTES: u64 = 192 * 1024 * 1024;

/// A row reference for the empty side of an aligned change (drawn hatched).
pub const FILLER: u32 = u32::MAX;

/// C#: `ComparisonLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Layout {
    Unified,
    #[default]
    Split,
    Stacked,
}

/// C#: `ComparisonStatus` (the document is built in one piece, so it is never "Loading" or "Canceled").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Complete,
    Failed,
    TooLarge,
}

/// What a source row is. `Note` is a collapsed-context separator ("N unchanged lines"; C#: `PatchLineKind.Hunk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RowKind {
    Context,
    Added,
    Removed,
    Note,
}

/// A changed byte range inside a row's text (C#: `ChangedSpan`, there in UTF-16 units).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub len: u32,
}

pub(crate) const FLAG_CR: u8 = 1;
pub(crate) const FLAG_ASCII: u8 = 2;

/// What the patch header says about the file (modes, rename, binary, submodule, added or deleted).
#[derive(Debug, Clone, Default)]
pub struct FileHeader {
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub is_new: bool,
    pub is_deleted: bool,
    pub is_binary: bool,
    pub renamed_from: Option<String>,
    pub renamed_to: Option<String>,
    /// The old file is still there: a copy (`renamed_from` and `renamed_to` are its two names).
    pub is_copy: bool,
    pub similarity: Option<u32>,
    pub old_object: Option<String>,
    pub new_object: Option<String>,
    pub is_submodule: bool,
    /// A symbolic link (mode 120000): its "text" is the link target, which never ends in a line terminator.
    pub is_symlink: bool,
}

impl FileHeader {
    pub fn is_rename(&self) -> bool {
        self.renamed_from.is_some()
    }

    /// Something else is there: a file became a link, or the like. Git deletes the one and adds the other.
    pub fn kind_changed(&self) -> bool {
        self.is_deleted && self.is_new
    }

    pub fn mode_changed(&self) -> bool {
        matches!((&self.old_mode, &self.new_mode), (Some(a), Some(b)) if a != b)
    }

    /// Whether a line of the header says that the file is a link.
    pub(crate) fn names_a_link(line: &str) -> bool {
        line.ends_with(" 120000") && (line.starts_with("index ") || line.contains(" mode "))
    }

    pub(crate) fn apply(&mut self, line: &str) {
        self.is_symlink |= Self::names_a_link(line);
        if let Some(rest) = line.strip_prefix("old mode ") {
            self.old_mode = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("new mode ") {
            self.new_mode = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("new file mode ") {
            self.is_new = true;
            let mode = rest.trim().to_string();
            self.is_submodule |= mode == "160000";
            self.new_mode = Some(mode);
        } else if let Some(rest) = line.strip_prefix("deleted file mode ") {
            self.is_deleted = true;
            let mode = rest.trim().to_string();
            self.is_submodule |= mode == "160000";
            self.old_mode = Some(mode);
        } else if line.starts_with("rename from ") || line.starts_with("copy from ") {
            let at = line.find(" from ").unwrap_or(0) + 6;
            self.renamed_from = Some(line[at..].to_string());
            self.is_copy = line.starts_with("copy ");
        } else if line.starts_with("rename to ") || line.starts_with("copy to ") {
            let at = line.find(" to ").unwrap_or(0) + 4;
            self.renamed_to = Some(line[at..].to_string());
        } else if let Some(rest) = line.strip_prefix("similarity index ") {
            let digits = rest.trim_end_matches('%');
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                self.similarity = digits.parse().ok();
            }
        } else if let Some(rest) = line.strip_prefix("index ") {
            // "index abc123..def456 100644" (the mode is present when it did not change).
            let mut fields = rest.split(' ').filter(|f| !f.is_empty());
            if let Some(range) = fields.next() {
                let mut ends = range.split("..");
                if let (Some(old), Some(new), None) = (ends.next(), ends.next(), ends.next()) {
                    self.old_object = Some(old.to_string());
                    self.new_object = Some(new.to_string());
                }
            }
            if fields.next() == Some("160000") {
                self.is_submodule = true;
            }
        } else if line == "GIT binary patch" || line.starts_with("Binary files ") {
            self.is_binary = true;
        }
    }
}

/// One display row (a source row), borrowed from the document.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    doc: &'a Document,
    id: usize,
}

impl<'a> Row<'a> {
    pub fn id(&self) -> u32 {
        self.id as u32
    }

    /// Code text without the patch marker, tabs expanded to 4-column stops, line ending removed. For a note, its text.
    pub fn text(&self) -> &'a str {
        let start = self.doc.text_start[self.id] as usize;
        &self.doc.text[start..start + self.doc.text_len[self.id] as usize]
    }

    pub fn kind(&self) -> RowKind {
        self.doc.kind[self.id]
    }

    /// Old-side line number, 0 when absent (and for notes).
    pub fn old_line(&self) -> u32 {
        if self.kind() == RowKind::Note { 0 } else { self.doc.old_line[self.id] }
    }

    /// New-side line number, 0 when absent.
    pub fn new_line(&self) -> u32 {
        self.doc.new_line[self.id]
    }

    /// For a collapsed-context note: the unchanged lines skipped between hunks (0 when unknown).
    pub fn hidden_lines(&self) -> u32 {
        if self.kind() == RowKind::Note { self.doc.old_line[self.id] } else { 0 }
    }

    pub fn is_note(&self) -> bool {
        self.kind() == RowKind::Note
    }

    pub fn is_change(&self) -> bool {
        matches!(self.kind(), RowKind::Added | RowKind::Removed)
    }

    pub fn is_added(&self) -> bool {
        self.kind() == RowKind::Added
    }

    /// Printable ASCII only, so a monospace font gives every character the same advance.
    pub fn is_ascii(&self) -> bool {
        self.doc.flags[self.id] & FLAG_ASCII != 0
    }

    /// The line ended with CR LF (the CR is not part of `text`).
    pub fn carriage_return(&self) -> bool {
        self.doc.flags[self.id] & FLAG_CR != 0
    }

    /// Width in monospace columns.
    pub fn columns(&self) -> u32 {
        self.doc.columns[self.id]
    }

    /// The painter counts Unicode scalars, which differ from byte offsets and wide glyph columns.
    pub fn character_count(&self) -> usize {
        let text = self.text();
        if self.is_ascii() {
            return text.len();
        }
        self.offsets().map_or_else(|| text.chars().count(), |index| index.count as usize)
    }

    fn offsets(&self) -> Option<&'a CharacterOffsets> {
        if self.doc.text_len[self.id] as usize <= CHARACTER_STEP {
            return None;
        }
        let rows = &self.doc.long_lines;
        rows.binary_search_by_key(&self.id(), |entry| entry.id).ok().map(|pos| &rows[pos])
    }

    /// Byte offset of a character, clamped to the end. At most one partial chunk is scanned.
    pub fn byte_at(&self, character: usize) -> usize {
        let text = self.text();
        if self.is_ascii() || character == 0 {
            return character.min(text.len());
        }
        let (start, remaining) = if let Some(index) = self.offsets() {
            if character >= index.count as usize {
                return text.len();
            }
            (index.bytes[character / CHARACTER_STEP] as usize, character % CHARACTER_STEP)
        } else {
            (0, character)
        };
        if remaining == 0 {
            return start;
        }
        text[start..].char_indices().nth(remaining).map_or(text.len(), |(offset, _)| start + offset)
    }

    /// Character offset of a byte boundary in a highlighted span.
    pub fn character_at(&self, byte: usize) -> usize {
        let text = self.text();
        let byte = text.floor_char_boundary(byte.min(text.len()));
        if self.is_ascii() || byte == 0 {
            return byte;
        }
        let Some(index) = self.offsets() else { return text[..byte].chars().count() };
        let chunk = index.bytes.partition_point(|&offset| offset as usize <= byte) - 1;
        chunk * CHARACTER_STEP + text[index.bytes[chunk] as usize..byte].chars().count()
    }

    /// The changed words of a replaced line.
    pub fn spans(&self) -> &'a [Span] {
        let start = self.doc.span_start[self.id] as usize;
        &self.doc.spans[start..start + self.doc.span_len[self.id] as usize]
    }

    /// A change the text does not show ("CRLF → LF", "tabs ⇄ spaces", "No newline at end of file"), drawn as a tag
    /// at the end of the line.
    pub fn invisible_change(&self) -> Option<&'a str> {
        match self.doc.note[self.id] {
            0 => None,
            index => Some(self.doc.notes[index as usize - 1].as_str()),
        }
    }
}

/// One checkpoint per shaping chunk, allocated only for long non-ASCII lines.
pub const CHARACTER_STEP: usize = 256;

#[derive(Debug)]
pub(crate) struct CharacterOffsets {
    id: u32,
    count: u32,
    bytes: Box<[u32]>,
}

/// A comparison: rows of both Split panes, the Unified list, change blocks and counts. Immutable once built.
#[derive(Debug, Default)]
pub struct Document {
    pub header: FileHeader,
    pub status: Option<Status>,
    pub error: Option<String>,
    /// R32's header message ("Binary file changed", "File renamed", "File permissions changed").
    pub message: Option<String>,
    pub additions: u32,
    pub removals: u32,
    /// Widest row in monospace columns.
    pub max_columns: u32,
    pub max_line_number: u32,
    /// Estimated memory of the rows, as C# counts it (for the limit and the cache).
    pub estimated_bytes: u64,
    /// How long building the rows took.
    pub build_ms: f64,

    pub(crate) text: String,
    pub(crate) text_start: Vec<u32>,
    pub(crate) text_len: Vec<u32>,
    pub(crate) kind: Vec<RowKind>,
    pub(crate) old_line: Vec<u32>,
    pub(crate) new_line: Vec<u32>,
    pub(crate) flags: Vec<u8>,
    pub(crate) span_start: Vec<u32>,
    pub(crate) span_len: Vec<u32>,
    pub(crate) note: Vec<u8>,
    pub(crate) columns: Vec<u32>,
    pub(crate) long_lines: Vec<CharacterOffsets>,
    pub(crate) split_bands: Vec<u32>,
    pub(crate) unified_bands: Vec<u32>,
    pub(crate) spans: Vec<Span>,
    pub(crate) notes: Vec<String>,

    pub(crate) before: Vec<u32>,
    pub(crate) after: Vec<u32>,
    pub(crate) unified: Vec<u32>,
    pub(crate) split_blocks: Vec<u32>,
    pub(crate) unified_blocks: Vec<u32>,
    /// Source rows with an old-side line, in old-file order.
    pub(crate) old_side: Vec<u32>,
    /// Source rows with a new-side line, in new-file order.
    pub(crate) new_side: Vec<u32>,
}

impl Document {
    /// A document that only carries a failure.
    pub fn failed(error: String) -> Document {
        Document { status: Some(Status::Failed), error: Some(error), ..Default::default() }
    }

    pub fn status(&self) -> Status {
        self.status.unwrap_or(Status::Complete)
    }

    /// Collapsed-context rows are recorded during the worker build, before the first hover.
    pub fn bands(&self, layout: Layout) -> &[u32] {
        if layout == Layout::Unified { &self.unified_bands } else { &self.split_bands }
    }

    pub(crate) fn index_line(&mut self, id: u32, text: &str) -> u32 {
        if text.len() <= CHARACTER_STEP {
            return display_columns(text);
        }
        let mut bytes = Vec::new();
        let mut count = 0u32;
        let mut columns = 0;
        for (byte, ch) in text.char_indices() {
            if (count as usize).is_multiple_of(CHARACTER_STEP) {
                bytes.push(byte as u32);
            }
            count += 1;
            columns += character_width(ch);
        }
        self.estimated_bytes += (std::mem::size_of::<CharacterOffsets>() + bytes.len() * 4) as u64;
        self.long_lines.push(CharacterOffsets { id, count, bytes: bytes.into_boxed_slice() });
        columns
    }

    /// The source row `id` (never `FILLER`).
    pub fn row(&self, id: u32) -> Row<'_> {
        Row { doc: self, id: id as usize }
    }

    /// Number of source rows (code lines and notes).
    pub fn source_count(&self) -> usize {
        self.kind.len()
    }

    /// Rows of one pane: `[Unified]` has one pane, Split and Stacked two (before, after). Entries are source ids or
    /// `FILLER`.
    pub fn pane_rows(&self, layout: Layout, pane: usize) -> &[u32] {
        match layout {
            Layout::Unified => &self.unified,
            _ if pane == 0 => &self.before,
            _ => &self.after,
        }
    }

    pub fn row_count(&self, layout: Layout) -> usize {
        match layout {
            Layout::Unified => self.unified.len(),
            _ => self.before.len(),
        }
    }

    /// Row indexes where a change block starts, for Previous/Next change.
    pub fn blocks(&self, layout: Layout) -> &[u32] {
        match layout {
            Layout::Unified => &self.unified_blocks,
            _ => &self.split_blocks,
        }
    }

    /// Source rows with an old-side line (for syntax colouring, in old-file order).
    pub fn old_side(&self) -> &[u32] {
        &self.old_side
    }

    /// Source rows with a new-side line.
    pub fn new_side(&self) -> &[u32] {
        &self.new_side
    }

    /// The text buffer range of a source row, for callers that want to avoid a `Row`.
    pub fn text_range(&self, id: u32) -> Range<usize> {
        let start = self.text_start[id as usize] as usize;
        start..start + self.text_len[id as usize] as usize
    }

    /// The centered message shown instead of rows: binary files, submodules, and changes with no text rows (a rename
    /// without edits, a mode change, an empty file added or deleted). None when the rows are the content.
    pub fn notice(&self) -> Option<String> {
        let header = &self.header;
        let short = |id: &str| -> String { id.chars().take(8).collect() };
        let is_binary = header.is_binary || self.message.as_deref() == Some("Binary file changed");
        if header.kind_changed() {
            // The lines of both parts are the content; those of a binary file can't be shown.
            let kind = |mode: &Option<String>| match mode.as_deref() {
                Some("120000") => "symbolic link",
                Some("160000") => "submodule",
                _ => "binary file",
            };
            return is_binary
                .then(|| format!("Type changed from {} to {}", kind(&header.old_mode), kind(&header.new_mode)));
        }
        if header.is_submodule {
            return Some(if header.is_new {
                match &header.new_object {
                    Some(added) => format!("Submodule added · {}", short(added)),
                    None => "Submodule added".into(),
                }
            } else if header.is_deleted {
                match &header.old_object {
                    Some(removed) => format!("Submodule removed · {}", short(removed)),
                    None => "Submodule removed".into(),
                }
            } else if let (Some(from), Some(to)) = (&header.old_object, &header.new_object) {
                format!("Submodule changed · {} → {}", short(from), short(to))
            } else {
                "Submodule changed".into()
            });
        }
        if is_binary {
            return Some(
                if header.is_new {
                    "Binary file added"
                } else if header.is_deleted {
                    "Binary file deleted"
                } else {
                    "Binary file changed"
                }
                .into(),
            );
        }
        if !self.before.is_empty() {
            return None;
        }
        if header.is_rename() {
            let how = if header.is_copy { "copied" } else { "renamed" };
            return Some(if header.mode_changed() {
                format!(
                    "File {how} and its mode changed from {} to {}",
                    header.old_mode.as_deref().unwrap_or(""),
                    header.new_mode.as_deref().unwrap_or("")
                )
            } else {
                format!("File {how} without changes")
            });
        }
        if header.mode_changed() {
            return Some(format!(
                "File mode changed from {} to {}",
                header.old_mode.as_deref().unwrap_or(""),
                header.new_mode.as_deref().unwrap_or("")
            ));
        }
        if header.is_new {
            return Some("Empty file added".into());
        }
        if header.is_deleted {
            return Some("Empty file deleted".into());
        }
        self.message.clone()
    }

    /// The file's state chip: added, deleted, renamed (with similarity), mode change.
    pub fn state_label(&self) -> Option<String> {
        let header = &self.header;
        if header.kind_changed() {
            return Some("Type changed".into());
        }
        if header.is_submodule {
            return Some("Submodule".into());
        }
        if header.is_new {
            return Some("Added".into());
        }
        if header.is_deleted {
            return Some("Deleted".into());
        }
        let mut parts = Vec::new();
        if header.is_rename() {
            let how = if header.is_copy { "Copied" } else { "Renamed" };
            parts.push(match header.similarity {
                Some(similarity) if similarity < 100 => format!("{how} · {similarity}% similar"),
                _ => how.to_string(),
            });
        }
        if header.mode_changed() {
            parts.push(format!(
                "Mode {} → {}",
                header.old_mode.as_deref().unwrap_or(""),
                header.new_mode.as_deref().unwrap_or("")
            ));
        }
        if parts.is_empty() { None } else { Some(parts.join(" · ")) }
    }
}

/// Monospace columns: wide CJK, Hangul and fullwidth forms take two; astral characters count as wide (C#:
/// `DiffRow.DisplayColumns`, which counts a surrogate pair as 2); combining marks and format characters take none.
pub fn display_columns(text: &str) -> u32 {
    text.chars().map(character_width).sum()
}

fn character_width(c: char) -> u32 {
    if c as u32 > 0xFFFF {
        2
    } else if crate::inline::is_zero_width(c) {
        0
    } else if is_wide(c) {
        2
    } else {
        1
    }
}

pub(crate) fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}
