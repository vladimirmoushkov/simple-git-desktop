//! Port of `Syntax/SyntaxService.cs` (and the token half of `ComparisonWorkflow.LoadSyntaxContext`).
//!
//! Syntax colouring of the diff's rows. The C# app tokenizes with TextMate grammars; here tree-sitter parses the full
//! text of each side once and the syntax tree is walked once. A node is coloured by its kind (comment, string, number,
//! type, keyword …) rather than by a per-language highlight query, so the same rules serve every grammar. Plain `.txt`
//! and unknown extensions get no colouring. The plain text is shown first; the colours arrive from a background task,
//! one `Tokens` per document indexed by source row. Token kinds live here; their colours stay with the views.

use std::sync::Arc;

use sgd_model::{Document, RowKind, TAB_SIZE};
use tree_sitter::{Node, Parser, TreeCursor};

use super::highlight;
use super::languages::{Lang, language_for};

/// Colour classes, in the order of the palette's `Code*` tokens (C#: `SyntaxClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Class {
    Plain = 0,
    Comment,
    String,
    Keyword,
    Number,
    Type,
    Function,
    Tag,
}

/// A coloured byte range of one row's text.
#[derive(Debug, Clone, Copy)]
pub struct TokenSpan {
    pub start: u32,
    pub len: u32,
    pub class: Class,
}

/// The coloured ranges of every source row of one document.
#[derive(Debug, Default)]
pub struct Tokens {
    row_start: Vec<u32>,
    spans: Vec<TokenSpan>,
}

impl Tokens {
    /// Ranges of source row `src`, sorted and non-overlapping; empty when the row has no colours.
    pub fn spans(&self, src: u32) -> &[TokenSpan] {
        let src = src as usize;
        match (self.row_start.get(src), self.row_start.get(src + 1)) {
            (Some(&a), Some(&b)) => &self.spans[a as usize..b as usize],
            _ => &[],
        }
    }
}

pub type SharedTokens = Arc<Tokens>;

/// Whether a path has a grammar (so the pane can skip reading the sides for plain text).
pub fn supports(path: &str) -> bool {
    language_for(path).is_some()
}

/// Per-line coloured ranges of one side's full text.
struct SideColours {
    /// Byte offset of each line's start.
    line_starts: Vec<usize>,
    lines: Vec<Vec<(u32, u32, Class)>>,
}

/// Lines longer than this (bytes) get no colours (C#: `MaxLineLength`).
const MAX_LINE_LENGTH: usize = 8000;
/// Sides with more lines than this get no colours (C#: `SyntaxTokens.MaxContextLines`).
const MAX_LINES: usize = 200_000;

fn class_of(byte: u8) -> Class {
    match byte {
        1 => Class::Comment,
        2 => Class::String,
        3 => Class::Keyword,
        4 => Class::Number,
        5 => Class::Type,
        6 => Class::Function,
        7 => Class::Tag,
        _ => Class::Plain,
    }
}

impl SideColours {
    /// Cuts the painted bytes (one `Class` byte per source byte) into per-line runs.
    fn from_paint(text: &str, paint: &[u8]) -> SideColours {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0usize];
        line_starts.extend(bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(index, _)| index + 1));
        let mut lines: Vec<Vec<(u32, u32, Class)>> = vec![Vec::new(); line_starts.len()];
        for (line, ranges) in lines.iter_mut().enumerate() {
            let start = line_starts[line];
            let end = line_starts.get(line + 1).map_or(bytes.len(), |next| next - 1);
            if end - start > MAX_LINE_LENGTH {
                continue;
            }
            let mut at = start;
            while at < end {
                let value = paint[at];
                if value == 0 {
                    at += 1;
                    continue;
                }
                let from = at;
                while at < end && paint[at] == value {
                    at += 1;
                }
                ranges.push(((from - start) as u32, (at - from) as u32, class_of(value)));
            }
        }
        SideColours { line_starts, lines }
    }
}

fn is_keyword_kind(kind: &str) -> bool {
    let bytes = kind.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let body = if bytes[0] == b'#' { &bytes[1..] } else { bytes };
    !body.is_empty() && body.iter().all(|b| b.is_ascii_lowercase() || *b == b'_')
}

fn is_call(kind: &str) -> bool {
    matches!(
        kind,
        "call_expression"
            | "invocation_expression"
            | "method_invocation"
            | "call"
            | "macro_invocation"
            | "new_expression"
    )
}

fn is_member(kind: &str) -> bool {
    matches!(
        kind,
        "member_access_expression"
            | "field_expression"
            | "member_expression"
            | "attribute"
            | "selector_expression"
            | "scoped_identifier"
            | "member_binding_expression"
    )
}

/// The colour of a node, and whether it is a unit (its children are not walked).
fn classify(node: &Node, field: Option<&str>, lang: Lang) -> Option<(Class, bool)> {
    let kind = node.kind();
    if !node.is_named() {
        return if is_keyword_kind(kind) { Some((Class::Keyword, true)) } else { None };
    }
    if kind.contains("comment") || kind.contains("Comment") {
        return Some((Class::Comment, true));
    }
    match kind {
        "true" | "false" | "null" | "none" | "nil" | "boolean_literal" | "null_literal" | "boolean" | "nullptr"
        | "this" | "self" | "super" => {
            return Some((Class::Keyword, true));
        }
        "type_identifier"
        | "primitive_type"
        | "predefined_type"
        | "builtin_type"
        | "sized_type_specifier"
        | "void_type"
        | "integral_type"
        | "floating_point_type"
        | "boolean_type" => {
            return Some((Class::Type, true));
        }
        "tag_name" => return Some((Class::Tag, true)),
        "attribute_name" | "class_name" | "id_name" | "property_name" | "namespace_name" => {
            return Some((Class::Type, true));
        }
        "atx_heading" | "setext_heading" => return Some((Class::Keyword, true)),
        "code_span" | "fenced_code_block" | "indented_code_block" | "link_destination" => {
            return Some((Class::String, true));
        }
        "AttValue" | "attribute_value" | "quoted_attribute_value" | "string_value" => {
            return Some((Class::String, true));
        }
        "string_content" | "string_fragment" => return Some((Class::String, true)),
        "escape_sequence" => return Some((Class::String, true)),
        _ => {}
    }
    if kind.contains("string") && !kind.contains("type") {
        // JSON object keys read as names, not as text.
        if lang == Lang::Json && field == Some("key") {
            return Some((Class::Type, true));
        }
        if kind == "concatenated_string" {
            return None;
        }
        return Some((Class::String, true));
    }
    if matches!(
        kind,
        "char_literal"
            | "character_literal"
            | "rune_literal"
            | "character"
            | "raw_string_literal"
            | "verbatim_string_literal"
            | "template_string"
            | "interpolated_string_expression"
    ) {
        return Some((Class::String, true));
    }
    if kind.contains("integer")
        || kind.contains("float")
        || kind.contains("number")
        || kind.contains("numeric")
        || kind.contains("real_literal")
        || kind.contains("int_literal")
        || kind.contains("imaginary")
        || kind.starts_with("hex_")
    {
        return Some((Class::Number, true));
    }
    // Names: types in a type position, functions at their declaration and call.
    if matches!(
        kind,
        "identifier" | "field_identifier" | "property_identifier" | "name" | "Name" | "shorthand_property_identifier"
    ) {
        let parent = node.parent()?;
        let parent_kind = parent.kind();
        if matches!(parent_kind, "STag" | "ETag" | "EmptyElemTag") {
            return Some((Class::Tag, true));
        }
        if parent_kind == "Attribute" {
            return Some((Class::Type, true));
        }
        if field == Some("type") {
            return Some((Class::Type, true));
        }
        if field == Some("name") {
            if parent_kind.contains("function") || parent_kind.contains("method") || parent_kind.contains("constructor")
            {
                return Some((Class::Function, true));
            }
            if parent_kind.contains("class")
                || parent_kind.contains("struct")
                || parent_kind.contains("interface")
                || parent_kind.contains("enum")
                || parent_kind.contains("trait")
                || parent_kind.contains("record")
                || parent_kind.contains("namespace")
            {
                return Some((Class::Type, true));
            }
            if is_member(parent_kind) && parent.parent().is_some_and(|grand| is_call(grand.kind())) {
                return Some((Class::Function, true));
            }
        }
        if is_call(parent_kind) && matches!(field, Some("function") | Some("name") | Some("macro")) {
            return Some((Class::Function, true));
        }
        if is_member(parent_kind)
            && matches!(field, Some("field") | Some("property") | Some("attribute") | Some("name"))
            && parent.parent().is_some_and(|grand| is_call(grand.kind()))
        {
            return Some((Class::Function, true));
        }
    }
    None
}

fn colour_side(text: &str, lang: Lang) -> Option<SideColours> {
    if text.bytes().filter(|b| *b == b'\n').count() >= MAX_LINES {
        return None;
    }
    let mut paint = vec![0u8; text.len()];
    if lang.grammar().is_none() {
        paint_lines(text, lang, &mut paint);
        return Some(SideColours::from_paint(text, &paint));
    }
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    let tree = parser.parse(text, None)?;
    if !highlight::paint(lang, &tree, text.as_bytes(), &mut paint) {
        paint_by_kind(&tree, lang, &mut paint);
    }
    Some(SideColours::from_paint(text, &paint))
}

/// Words of a line as (start, end) byte offsets.
fn words(line: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &line[at..];
        let skipped = rest.len() - rest.trim_start().len();
        let start = at + skipped;
        if start >= line.len() {
            return None;
        }
        let length = line[start..].find(char::is_whitespace).unwrap_or(line.len() - start);
        at = start + length;
        Some((start, at))
    })
}

/// The languages without a grammar, coloured a line at a time: ignore files (comments and `!`), attribute files
/// (comments, attribute names and values) and the rebase todo list (command, then the commit).
fn paint_lines(text: &str, lang: Lang, paint: &mut [u8]) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let begin = start + (body.len() - trimmed.len());
        if trimmed.starts_with('#') {
            paint[begin..start + body.len()].fill(Class::Comment as u8);
            continue;
        }
        match lang {
            Lang::Gitignore if trimmed.starts_with('!') => paint[begin] = Class::Keyword as u8,
            Lang::Gitattributes => {
                for (from, to) in words(trimmed).skip(1) {
                    let word = &trimmed[from..to];
                    let name_from = from + word.len() - word.trim_start_matches(['-', '!']).len();
                    let name_to = from + word.find('=').unwrap_or(word.len());
                    paint[begin + name_from..begin + name_to].fill(Class::Type as u8);
                    if name_to < to {
                        paint[begin + name_to + 1..begin + to].fill(Class::String as u8);
                    }
                }
            }
            Lang::GitRebase => {
                let mut found = words(trimmed);
                if let Some((from, to)) = found.next() {
                    paint[begin + from..begin + to].fill(Class::Keyword as u8);
                }
                if let Some((from, to)) = found.next() {
                    paint[begin + from..begin + to].fill(Class::Number as u8);
                }
            }
            _ => {}
        }
    }
}

/// The fallback for a language without a highlight query: walks the tree once and paints each node by its kind.
fn paint_by_kind(tree: &tree_sitter::Tree, lang: Lang, paint: &mut [u8]) {
    let mut cursor: TreeCursor = tree.walk();
    let mut descend = true;
    loop {
        if descend {
            let node = cursor.node();
            if let Some((class, unit)) = classify(&node, cursor.field_name(), lang) {
                let (start, end) = (node.start_byte(), node.end_byte().min(paint.len()));
                if end > start {
                    paint[start..end].fill(class as u8);
                }
                if unit {
                    descend = false;
                }
            }
        }
        if descend && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                descend = true;
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// Maps a raw line's byte offsets to the offsets in its tab-expanded text (tabs to 4-column stops, as the rows
/// have them). Returns None when the line has no tab (offsets are the same).
fn expanded_offsets(raw: &str) -> Option<Vec<u32>> {
    if !raw.contains('\t') {
        return None;
    }
    let mut map = Vec::with_capacity(raw.len() + 1);
    let mut column = 0usize;
    let mut offset = 0u32;
    for c in raw.chars() {
        for _ in 0..c.len_utf8() {
            map.push(offset);
        }
        if c == '\t' {
            let pad = TAB_SIZE - column % TAB_SIZE;
            column += pad;
            offset += pad as u32;
        } else {
            column += 1;
            offset += c.len_utf8() as u32;
        }
    }
    map.push(offset);
    Some(map)
}

/// Rows up to which the patch-text colours are computed with the read (larger documents wait for the full files).
pub const PATCH_COLOUR_ROWS: usize = 5000;
/// Line numbers beyond which a side is not rebuilt from the rows (the blank gaps would cost more than they help).
const PATCH_COLOUR_LINES: u32 = 200_000;

/// Colours from the patch text alone, shown until the full files arrive (C#: the patch-text colours of
/// `ComparisonWorkflow` before `LoadSyntaxContext`): each side's lines are rebuilt from the rows at their own line
/// numbers, the collapsed gaps left blank, and parsed like a file.
pub fn colour_from_rows(doc: &Document, path: &str, old_path: Option<&str>) -> Option<Tokens> {
    language_for(path).or_else(|| old_path.and_then(language_for))?;
    let mut old: Vec<&str> = Vec::new();
    let mut new: Vec<&str> = Vec::new();
    fn place<'a>(lines: &mut Vec<&'a str>, number: u32, text: &'a str) {
        let index = number as usize - 1;
        if lines.len() <= index {
            lines.resize(index + 1, "");
        }
        lines[index] = text;
    }
    for src in 0..doc.source_count() as u32 {
        let row = doc.row(src);
        if row.is_note() || row.old_line() > PATCH_COLOUR_LINES || row.new_line() > PATCH_COLOUR_LINES {
            continue;
        }
        if row.old_line() > 0 && row.kind() != RowKind::Added {
            place(&mut old, row.old_line(), row.text());
        }
        if row.new_line() > 0 && row.kind() != RowKind::Removed {
            place(&mut new, row.new_line(), row.text());
        }
    }
    let (old, new) = (
        old.join(
            "
",
        ),
        new.join(
            "
",
        ),
    );
    colour(doc, path, old_path, Some(&old), Some(&new))
}

/// Colours the rows of `doc`: parses the old and new side texts (None: that side has no text) with the grammar of
/// `path`. Returns None when there is no grammar or nothing parsed.
pub fn colour(
    doc: &Document,
    path: &str,
    old_path: Option<&str>,
    old: Option<&str>,
    new: Option<&str>,
) -> Option<Tokens> {
    let lang = language_for(path).or_else(|| old_path.and_then(language_for))?;
    let old_colours = old.and_then(|text| colour_side(text, lang));
    let new_colours = new.and_then(|text| colour_side(text, lang));
    if old_colours.is_none() && new_colours.is_none() {
        return None;
    }
    let count = doc.source_count();
    let mut tokens = Tokens { row_start: Vec::with_capacity(count + 1), spans: Vec::new() };
    for src in 0..count as u32 {
        tokens.row_start.push(tokens.spans.len() as u32);
        let row = doc.row(src);
        if row.is_note() || row.text().is_empty() {
            continue;
        }
        let (colours, text, line_number) = match row.kind() {
            RowKind::Removed => (old_colours.as_ref(), old, row.old_line()),
            _ if row.new_line() > 0 => (new_colours.as_ref(), new, row.new_line()),
            _ => (old_colours.as_ref(), old, row.old_line()),
        };
        let (Some(colours), Some(text)) = (colours, text) else { continue };
        let index = line_number as usize - 1;
        let Some(ranges) = colours.lines.get(index).filter(|r| !r.is_empty()) else { continue };
        let start = colours.line_starts[index];
        let end = colours.line_starts.get(index + 1).copied().unwrap_or(text.len());
        let raw = text[start..end].trim_end_matches(['\n', '\r']);
        let map = expanded_offsets(raw);
        let shown = row.text();
        // The rows and the file must agree; if the file moved on since the patch was read, show plain text.
        let expanded_len = map.as_ref().map_or(raw.len(), |m| *m.last().unwrap() as usize);
        if expanded_len != shown.len() {
            continue;
        }
        for &(from, len, class) in ranges {
            let (mut from, mut to) = (from as usize, (from + len) as usize);
            from = from.min(raw.len());
            to = to.min(raw.len());
            if let Some(map) = &map {
                from = map[from] as usize;
                to = map[to] as usize;
            }
            if to > from && shown.is_char_boundary(from) && shown.is_char_boundary(to) {
                tokens.spans.push(TokenSpan { start: from as u32, len: (to - from) as u32, class });
            }
        }
    }
    tokens.row_start.push(tokens.spans.len() as u32);
    Some(tokens)
}

/// Every coloured range of `text` as (its text, class), for the tests (None: no grammar).
#[cfg(test)]
pub(super) fn colour_text_for_tests(path: &str, text: &str) -> Option<Vec<(String, Class)>> {
    let colours = colour_side(text, language_for(path)?)?;
    let mut out = Vec::new();
    for (line, ranges) in colours.lines.iter().enumerate() {
        let start = colours.line_starts[line];
        for &(from, len, class) in ranges {
            out.push((text[start + from as usize..start + (from + len) as usize].to_string(), class));
        }
    }
    Some(out)
}
