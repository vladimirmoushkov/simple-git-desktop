//! Port of `Syntax/SyntaxService.cs` (and the token half of `ComparisonWorkflow.LoadSyntaxContext`).
//!
//! Syntax colouring of the diff's rows. The C# app tokenizes with TextMate grammars; here tree-sitter parses the full
//! text of each side once and the syntax tree is walked once. A node is coloured by its kind (comment, string, number,
//! type, keyword …) rather than by a per-language highlight query, so the same rules serve every grammar. Plain `.txt`
//! and unknown extensions get no colouring. The plain text is shown first; the colours arrive from a background task,
//! one `Tokens` per document indexed by source row. Token kinds live here; their colours stay with the views.

use std::sync::Arc;

use sgd_model::{Document, RowKind, TAB_SIZE};
use tree_sitter::{Language, Node, Parser, TreeCursor};

/// Colour classes, in the order of the palette's `Code*` tokens (C#: `SyntaxClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Class {
    #[allow(dead_code)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    CSharp,
    Rust,
    JavaScript,
    TypeScript,
    Tsx,
    Json,
    Python,
    Markdown,
    Xml,
    Html,
    Css,
    Go,
    Java,
    C,
    Cpp,
}

impl Lang {
    fn language(self) -> Language {
        match self {
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Json => tree_sitter_json::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Markdown => tree_sitter_md::LANGUAGE.into(),
            Lang::Xml => tree_sitter_xml::LANGUAGE_XML.into(),
            Lang::Html => tree_sitter_html::LANGUAGE.into(),
            Lang::Css => tree_sitter_css::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
            Lang::C => tree_sitter_c::LANGUAGE.into(),
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        }
    }
}

/// The grammar for a path, by extension (None: no colouring).
fn language_for(path: &str) -> Option<Lang> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "cs" | "csx" => Lang::CSharp,
        "rs" => Lang::Rust,
        "js" | "jsx" | "mjs" | "cjs" => Lang::JavaScript,
        "ts" | "mts" | "cts" => Lang::TypeScript,
        "tsx" => Lang::Tsx,
        "json" | "jsonc" => Lang::Json,
        "py" | "pyw" => Lang::Python,
        "md" | "markdown" => Lang::Markdown,
        "xml" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "xaml" | "axaml" | "svg" | "config" | "xsd"
        | "resx" | "nuspec" | "plist" => Lang::Xml,
        "html" | "htm" | "xhtml" => Lang::Html,
        "css" => Lang::Css,
        "go" => Lang::Go,
        "java" => Lang::Java,
        "c" | "h" => Lang::C,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++" => Lang::Cpp,
        _ => return None,
    })
}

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

impl SideColours {
    fn add(&mut self, start: usize, end: usize, class: Class) {
        if end <= start {
            return;
        }
        let first = self.line_starts.partition_point(|&s| s <= start) - 1;
        let mut line = first;
        let mut from = start;
        while from < end {
            let line_end = self.line_starts.get(line + 1).copied().unwrap_or(usize::MAX);
            let to = end.min(line_end);
            let line_start = self.line_starts[line];
            if to > from {
                self.lines[line].push(((from - line_start) as u32, (to - from) as u32, class));
            }
            from = to;
            line += 1;
            if line >= self.lines.len() {
                break;
            }
        }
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
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    let tree = parser.parse(text, None)?;
    let mut line_starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            line_starts.push(index + 1);
        }
    }
    let lines = vec![Vec::new(); line_starts.len()];
    let mut colours = SideColours { line_starts, lines };
    let mut cursor: TreeCursor = tree.walk();
    let mut descend = true;
    loop {
        if descend {
            let node = cursor.node();
            if let Some((class, unit)) = classify(&node, cursor.field_name(), lang) {
                colours.add(node.start_byte(), node.end_byte(), class);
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
                return Some(colours);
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
