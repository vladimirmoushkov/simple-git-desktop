//! Port of `Workflow/CommitMarkdown.cs`.
//!
//! Read-only preview of a commit message written in Markdown. The C# code walks the tree Markdig builds with its
//! advanced extensions; this module has no Markdown crate to lean on (none is vendored, and the port adds no
//! network-fetched dependency), so it parses the Markdown itself: CommonMark's blocks (ATX and setext headings,
//! paragraphs, fenced and indented code, block quotes, bullet and ordered lists, thematic breaks, HTML blocks, link
//! reference definitions) and inlines (emphasis by the delimiter-run rules, code spans, inline and reference links,
//! images, `<autolinks>`, entities, inline HTML, hard and soft breaks, backslash escapes), plus the extensions the
//! preview shows: `~~strike~~`, task lists (`- [x]`), bare `http://`, `https://`, `ftp://` and `www.` links, and
//! `^`, `++`, `==` and single-`~` emphasis, which Markdig drops the delimiters of and renders as plain text. Pipe
//! tables, grid tables and HTML blocks come out as `Raw` blocks holding the source as written.
//!
//! The preview is only ever rendered: nothing here writes Markdown back, so the user's text, including `~~strike~~`,
//! escapes and headings of any level, is never rewritten (inconsistency 6). Worker thread.
//!
//! Deviations: adjacent plain text of the same style is one run (Markdig splits at escapes and entities); named
//! entities are a table of the common ones (Markdig has HTML5's 2,000); the Markdig extensions that need their own
//! blocks (footnotes, definition lists, abbreviations, figures, custom containers, math, `{attributes}`, SmartyPants)
//! are not parsed and their text shows as written.

use std::collections::HashMap;

/// C#: `MarkdownBlockKind`. `Quote` is never produced: a quote's blocks carry `quote_depth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownBlockKind {
    Heading,
    Paragraph,
    ListItem,
    Code,
    Quote,
    Rule,
    Raw,
}

/// A styled run of text in the preview. C#: `MarkdownRun`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
    pub line_break: bool,
}

/// One block of the preview. `depth` is the list nesting; `quote_depth` the quote nesting; `marker` the bullet or
/// number of a list item; `text` the verbatim text of code and raw blocks. C#: `MarkdownBlock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownBlock {
    pub kind: MarkdownBlockKind,
    pub runs: Vec<MarkdownRun>,
    pub level: usize,
    pub depth: usize,
    pub quote_depth: usize,
    pub marker: Option<String>,
    pub text: Option<String>,
}

impl MarkdownBlock {
    fn new(kind: MarkdownBlockKind, depth: usize, quote_depth: usize) -> Self {
        MarkdownBlock { kind, runs: Vec::new(), level: 0, depth, quote_depth, marker: None, text: None }
    }
}

/// C#: `CommitMarkdown`.
pub struct CommitMarkdown;

impl CommitMarkdown {
    pub fn parse(text: &str) -> Vec<MarkdownBlock> {
        Self::parse_cancellable(text, &|| false).unwrap_or_default()
    }

    /// Parses unless `cancelled` turns true between top-level blocks (C#: the `CancellationToken`); then `None`.
    pub fn parse_cancellable(text: &str, cancelled: &dyn Fn() -> bool) -> Option<Vec<MarkdownBlock>> {
        let mut parser = Parser { source: text, definitions: HashMap::new(), drafts: Vec::new() };
        let lines = split_lines(text);
        parser.parse_blocks(&lines, 0, 0, Some(cancelled))?;
        let drafts = std::mem::take(&mut parser.drafts);
        Some(drafts.into_iter().map(|draft| parser.finish(draft)).collect())
    }
}

// ====================================================================== blocks

/// One line with the container prefixes already taken off. `offset` is where `text` starts in the source.
#[derive(Debug, Clone)]
struct Line {
    text: String,
    offset: usize,
}

impl Line {
    fn end(&self) -> usize {
        self.offset + self.text.len()
    }
}

/// A block whose inline content is still source text (the definitions it may use are not all known yet).
struct Draft {
    block: MarkdownBlock,
    inline: Option<String>,
}

struct Parser<'a> {
    source: &'a str,
    definitions: HashMap<String, String>,
    drafts: Vec<Draft>,
}

fn split_lines(source: &str) -> Vec<Line> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(Line { text: source[start..i].to_string(), offset: start });
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(Line { text: source[start..i].to_string(), offset: start });
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        lines.push(Line { text: source[start..].to_string(), offset: start });
    }
    lines
}

fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c == ' ' || c == '\t')
}

/// The indentation in columns (a tab goes to the next multiple of 4) and in bytes.
fn indent(text: &str) -> (usize, usize) {
    let mut columns = 0;
    let mut bytes = 0;
    for c in text.chars() {
        match c {
            ' ' => columns += 1,
            '\t' => columns += 4 - columns % 4,
            _ => break,
        }
        bytes += 1;
    }
    (columns, bytes)
}

/// Removes up to `columns` of indentation; a tab only partly used leaves its remaining columns as spaces.
fn strip_columns(line: &Line, columns: usize) -> Line {
    let mut used = 0;
    let mut bytes = 0;
    for c in line.text.chars() {
        if used >= columns {
            break;
        }
        match c {
            ' ' => used += 1,
            '\t' => {
                let width = 4 - used % 4;
                if used + width > columns {
                    let rest = used + width - columns;
                    return Line {
                        text: format!("{}{}", " ".repeat(rest), &line.text[bytes + 1..]),
                        offset: line.offset + bytes + 1,
                    };
                }
                used += width;
            }
            _ => break,
        }
        bytes += 1;
    }
    Line { text: line.text[bytes..].to_string(), offset: line.offset + bytes }
}

/// The text after the indentation.
fn content(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

struct Fence {
    ch: char,
    length: usize,
    indent: usize,
}

fn fence_start(text: &str) -> Option<Fence> {
    let (columns, _) = indent(text);
    if columns > 3 {
        return None;
    }
    let rest = content(text);
    let ch = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let length = rest.chars().take_while(|c| *c == ch).count();
    if length < 3 {
        return None;
    }
    // The info string of a backtick fence has no backtick.
    if ch == '`' && rest[length..].contains('`') {
        return None;
    }
    Some(Fence { ch, length, indent: columns })
}

fn atx_heading(text: &str) -> Option<(usize, String)> {
    let (columns, _) = indent(text);
    if columns > 3 {
        return None;
    }
    let rest = content(text);
    let level = rest.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &rest[level..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return None;
    }
    let mut body = after.trim();
    // A closing sequence of #s, set off by a space (or the whole content).
    let hashes = body.chars().rev().take_while(|c| *c == '#').count();
    if hashes > 0 {
        let before = &body[..body.len() - hashes];
        if before.is_empty() || before.ends_with([' ', '\t']) {
            body = before.trim_end();
        }
    }
    Some((level, body.to_string()))
}

fn is_thematic_break(text: &str) -> bool {
    let (columns, _) = indent(text);
    if columns > 3 {
        return false;
    }
    let rest = content(text);
    let Some(ch) = rest.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else { return false };
    let mut count = 0;
    for c in rest.chars() {
        if c == ch {
            count += 1;
        } else if c != ' ' && c != '\t' {
            return false;
        }
    }
    count >= 3
}

/// `Some(1)` or `Some(2)` for a setext underline of `=` or `-`.
fn setext_underline(text: &str) -> Option<usize> {
    let (columns, _) = indent(text);
    if columns > 3 {
        return None;
    }
    let rest = content(text).trim_end();
    let ch = rest.chars().next().filter(|c| *c == '=' || *c == '-')?;
    rest.chars().all(|c| c == ch).then_some(if ch == '=' { 1 } else { 2 })
}

fn is_quote_start(text: &str) -> bool {
    indent(text).0 <= 3 && content(text).starts_with('>')
}

struct Marker {
    ordered: bool,
    /// The bullet, or the delimiter (`.` or `)`) of an ordered marker.
    ch: char,
    number: String,
    /// The columns the item's content is indented by.
    width: usize,
    /// The line has nothing after the marker.
    empty: bool,
    /// Where the item's text starts in the line, in bytes.
    text_start: usize,
}

fn list_marker(text: &str) -> Option<Marker> {
    let (columns, bytes) = indent(text);
    if columns > 3 {
        return None;
    }
    let rest = &text[bytes..];
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    let (ordered, ch, number, marker_len) = if matches!(first, '-' | '+' | '*') {
        (false, first, String::new(), 1)
    } else if first.is_ascii_digit() {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 9 {
            return None;
        }
        let delimiter = rest[digits..].chars().next().filter(|c| *c == '.' || *c == ')')?;
        (true, delimiter, rest[..digits].to_string(), digits + 1)
    } else {
        return None;
    };
    let after = &rest[marker_len..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return None;
    }
    let spaces_bytes = after.len() - content(after).len();
    let (spaces_columns, _) = indent(after);
    let empty = is_blank(after);
    // Five or more spaces after the marker: the content is an indented code block, so the marker takes one.
    let (taken_columns, taken_bytes) =
        if empty || spaces_columns > 4 { (1, 1.min(spaces_bytes)) } else { (spaces_columns, spaces_bytes) };
    Some(Marker {
        ordered,
        ch,
        number,
        width: columns + marker_len + taken_columns,
        empty,
        text_start: bytes + marker_len + taken_bytes,
    })
}

/// Whether a line ends a paragraph (starts a block that may interrupt one).
fn interrupts_paragraph(text: &str) -> bool {
    if fence_start(text).is_some() || atx_heading(text).is_some() || is_thematic_break(text) || is_quote_start(text) {
        return true;
    }
    if html_block_start(text).is_some_and(|condition| condition != 7) {
        return true;
    }
    match list_marker(text) {
        // An empty item, or an ordered one that does not start at 1, does not interrupt a paragraph.
        Some(marker) => !marker.empty && (!marker.ordered || marker.number.trim_start_matches('0') == "1"),
        None => false,
    }
}

const HTML_BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "section",
    "source",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

/// The CommonMark HTML block start condition (1 to 7) of a line, if it starts one.
fn html_block_start(text: &str) -> Option<u8> {
    if indent(text).0 > 3 {
        return None;
    }
    let rest = content(text);
    if !rest.starts_with('<') {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    for tag in ["<script", "<pre", "<style", "<textarea"] {
        if let Some(after) = lower.strip_prefix(tag)
            && (after.is_empty() || after.starts_with([' ', '\t', '>']))
        {
            return Some(1);
        }
    }
    if rest.starts_with("<!--") {
        return Some(2);
    }
    if rest.starts_with("<?") {
        return Some(3);
    }
    if rest.starts_with("<![CDATA[") {
        return Some(5);
    }
    if rest.len() > 2 && rest.starts_with("<!") && rest.as_bytes()[2].is_ascii_alphabetic() {
        return Some(4);
    }
    let name_start = if lower.starts_with("</") { 2 } else { 1 };
    let name: String = lower[name_start..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    if !name.is_empty() && HTML_BLOCK_TAGS.contains(&name.as_str()) {
        let after = &lower[name_start + name.len()..];
        if after.is_empty() || after.starts_with([' ', '\t', '>']) || after.starts_with("/>") {
            return Some(6);
        }
    }
    // Condition 7: a complete open or closing tag alone on the line.
    let trimmed = rest.trim_end();
    if let Some(end) = inline_html_end(trimmed, 0)
        && end == trimmed.len()
        && !["script", "style", "pre", "textarea"].contains(&name.as_str())
        && trimmed[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
    {
        return Some(7);
    }
    None
}

/// Whether a line ends an HTML block of this start condition.
fn html_block_ends(condition: u8, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    match condition {
        1 => ["</script>", "</pre>", "</style>", "</textarea>"].iter().any(|end| lower.contains(end)),
        2 => text.contains("-->"),
        3 => text.contains("?>"),
        4 => text.contains('>'),
        5 => text.contains("]]>"),
        _ => false,
    }
}

/// A pipe table's delimiter row: cells of dashes with optional colons, between pipes.
fn is_table_delimiter(text: &str) -> bool {
    let row = text.trim();
    if row.is_empty() || !row.contains('-') || !row.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
        return false;
    }
    let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
    cells.iter().all(|cell| {
        let dashes = cell.trim_matches(':');
        !dashes.is_empty() && dashes.chars().all(|c| c == '-') && cell.matches(':').count() <= 2
    }) && (row.contains('|') || cells.len() > 1)
}

fn is_grid_table_start(text: &str) -> bool {
    let rest = content(text).trim_end();
    indent(text).0 <= 3
        && rest.len() >= 3
        && rest.starts_with('+')
        && rest.ends_with('+')
        && rest.chars().all(|c| matches!(c, '+' | '-' | '=' | ':'))
        && rest.contains('-') | rest.contains('=')
}

impl Parser<'_> {
    fn push(&mut self, block: MarkdownBlock, inline: Option<String>) {
        self.drafts.push(Draft { block, inline });
    }

    /// Parses `lines` into blocks (appended to `self.drafts`). `None` when cancelled.
    fn parse_blocks(
        &mut self,
        lines: &[Line],
        depth: usize,
        quote: usize,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Option<()> {
        let mut i = 0;
        while i < lines.len() {
            if cancelled.is_some_and(|cancelled| cancelled()) {
                return None;
            }
            let line = &lines[i];
            let text = line.text.as_str();
            if is_blank(text) {
                i += 1;
                continue;
            }
            let (columns, _) = indent(text);

            // Indented code.
            if columns >= 4 {
                let mut end = i;
                let mut last_code = i;
                while end < lines.len() && (is_blank(&lines[end].text) || indent(&lines[end].text).0 >= 4) {
                    if !is_blank(&lines[end].text) {
                        last_code = end;
                    }
                    end += 1;
                }
                let code: Vec<String> = lines[i..=last_code].iter().map(|line| strip_columns(line, 4).text).collect();
                let mut block = MarkdownBlock::new(MarkdownBlockKind::Code, depth, quote);
                block.text = Some(code.join("\n"));
                self.push(block, None);
                i = last_code + 1;
                continue;
            }

            if let Some(fence) = fence_start(text) {
                let mut j = i + 1;
                let mut code = Vec::new();
                while j < lines.len() {
                    let candidate = &lines[j].text;
                    let closing = indent(candidate).0 <= 3 && {
                        let rest = content(candidate).trim_end();
                        rest.len() >= fence.length && rest.chars().all(|c| c == fence.ch)
                    };
                    if closing {
                        j += 1;
                        break;
                    }
                    code.push(strip_columns(&lines[j], fence.indent).text);
                    j += 1;
                }
                let mut block = MarkdownBlock::new(MarkdownBlockKind::Code, depth, quote);
                block.text = Some(code.join("\n"));
                self.push(block, None);
                i = j;
                continue;
            }

            if let Some((level, body)) = atx_heading(text) {
                let mut block = MarkdownBlock::new(MarkdownBlockKind::Heading, depth, quote);
                block.level = level;
                self.push(block, Some(body));
                i += 1;
                continue;
            }

            if is_thematic_break(text) {
                self.push(MarkdownBlock::new(MarkdownBlockKind::Rule, depth, quote), None);
                i += 1;
                continue;
            }

            if is_quote_start(text) {
                i = self.parse_quote(lines, i, depth, quote, cancelled)?;
                continue;
            }

            if let Some(marker) = list_marker(text) {
                i = self.parse_list(lines, i, marker, depth, quote, cancelled)?;
                continue;
            }

            if let Some(condition) = html_block_start(text) {
                let mut j = i;
                if condition >= 6 {
                    while j < lines.len() && !is_blank(&lines[j].text) {
                        j += 1;
                    }
                } else {
                    loop {
                        let ends = html_block_ends(condition, &lines[j].text);
                        j += 1;
                        if ends || j >= lines.len() {
                            break;
                        }
                    }
                }
                self.push_raw(&lines[i..j], depth, quote);
                i = j;
                continue;
            }

            if is_grid_table_start(text) {
                let mut j = i;
                while j < lines.len() && !is_blank(&lines[j].text) {
                    j += 1;
                }
                self.push_raw(&lines[i..j], depth, quote);
                i = j;
                continue;
            }

            i = self.parse_paragraph(lines, i, depth, quote);
        }
        Some(())
    }

    fn push_raw(&mut self, lines: &[Line], depth: usize, quote: usize) {
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else { return };
        let raw = self.source.get(first.offset..last.end()).unwrap_or("").trim_end_matches(['\r', '\n']);
        if raw.is_empty() {
            return;
        }
        let mut block = MarkdownBlock::new(MarkdownBlockKind::Raw, depth, quote);
        block.text = Some(raw.to_string());
        self.push(block, None);
    }

    fn parse_quote(
        &mut self,
        lines: &[Line],
        start: usize,
        depth: usize,
        quote: usize,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Option<usize> {
        let mut inner: Vec<Line> = Vec::new();
        let mut i = start;
        while i < lines.len() {
            let line = &lines[i];
            if is_quote_start(&line.text) {
                let (_, bytes) = indent(&line.text);
                let after = &line.text[bytes + 1..];
                let skip = if after.starts_with(' ') { 1 } else { 0 };
                inner.push(Line { text: after[skip..].to_string(), offset: line.offset + bytes + 1 + skip });
            } else if !is_blank(&line.text)
                && inner.last().is_some_and(|last| !is_blank(&last.text))
                && !interrupts_paragraph(&line.text)
                && !last_is_fence_or_code(&inner)
            {
                // A lazy continuation of the paragraph the quote ends in.
                inner.push(line.clone());
            } else {
                break;
            }
            i += 1;
        }
        self.parse_blocks(&inner, depth, quote + 1, cancelled)?;
        Some(i)
    }

    fn parse_list(
        &mut self,
        lines: &[Line],
        start: usize,
        first: Marker,
        depth: usize,
        quote: usize,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Option<usize> {
        let ordered = first.ordered;
        let delimiter = first.ch;
        let mut number: i64 = first.number.parse().unwrap_or(1);
        let mut marker = first;
        let mut i = start;
        loop {
            let width = marker.width;
            let first_line = &lines[i];
            let mut item: Vec<Line> = vec![Line {
                text: first_line.text[marker.text_start.min(first_line.text.len())..].to_string(),
                offset: first_line.offset + marker.text_start.min(first_line.text.len()),
            }];
            let mut j = i + 1;
            while j < lines.len() {
                let line = &lines[j];
                if is_blank(&line.text) {
                    // A blank line right after an empty first line ends an item that has no content at all.
                    if marker.empty && item.len() == 1 {
                        break;
                    }
                    item.push(Line { text: String::new(), offset: line.offset });
                    j += 1;
                    continue;
                }
                if indent(&line.text).0 >= width {
                    item.push(strip_columns(line, width));
                    j += 1;
                    continue;
                }
                let previous_is_text =
                    item.last().is_some_and(|last| !is_blank(&last.text)) && !last_is_fence_or_code(&item);
                if previous_is_text && !interrupts_paragraph(&line.text) && list_marker(&line.text).is_none() {
                    item.push(line.clone());
                    j += 1;
                    continue;
                }
                break;
            }
            while item.last().is_some_and(|last| is_blank(&last.text)) {
                item.pop();
            }
            let number_marker = ordered.then(|| format!("{number}{delimiter}"));
            number += 1;
            self.emit_item(&item, number_marker, depth, quote, cancelled)?;

            // The next item: a marker of the same kind, in the same place.
            i = j;
            let same = lines
                .get(i)
                .and_then(|line| list_marker(&line.text))
                .filter(|next| next.ordered == ordered && next.ch == delimiter && !is_thematic_break(&lines[i].text));
            match same {
                Some(next) => marker = next,
                None => return Some(i),
            }
        }
    }

    /// One list item: the first paragraph becomes the item's own block, the rest nests one deeper.
    fn emit_item(
        &mut self,
        item: &[Line],
        number_marker: Option<String>,
        depth: usize,
        quote: usize,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Option<()> {
        let bullet = if depth.is_multiple_of(2) { "•" } else { "◦" };
        let outer = std::mem::take(&mut self.drafts);
        self.parse_blocks(item, depth + 1, quote, cancelled)?;
        let mut children = std::mem::replace(&mut self.drafts, outer);
        let text_marker = number_marker.unwrap_or_else(|| bullet.to_string());
        let mut item_block = MarkdownBlock::new(MarkdownBlockKind::ListItem, depth, quote);
        item_block.marker = Some(text_marker);
        if children.first().is_some_and(|draft| draft.block.kind == MarkdownBlockKind::Paragraph) {
            let first = children.remove(0);
            let mut text = first.inline.unwrap_or_default();
            if let Some(task) = take_task_marker(&mut text) {
                item_block.marker = Some(if task { "☑" } else { "☐" }.to_string());
            }
            self.push(item_block, Some(text));
        } else {
            self.push(item_block, None);
        }
        self.drafts.extend(children);
        Some(())
    }

    /// Collects a paragraph (or a setext heading, a pipe table or definitions) starting at `start`.
    fn parse_paragraph(&mut self, lines: &[Line], start: usize, depth: usize, quote: usize) -> usize {
        // A pipe table: a header row, then a delimiter row.
        if lines[start].text.contains('|') && lines.get(start + 1).is_some_and(|next| is_table_delimiter(&next.text)) {
            let mut j = start + 2;
            while j < lines.len() && !is_blank(&lines[j].text) && !interrupts_paragraph(&lines[j].text) {
                j += 1;
            }
            self.push_raw(&lines[start..j], depth, quote);
            return j;
        }

        let mut j = start;
        let mut heading = None;
        while j < lines.len() {
            let line = &lines[j];
            if is_blank(&line.text) {
                break;
            }
            if j > start {
                if let Some(level) = setext_underline(&line.text) {
                    heading = Some(level);
                    break;
                }
                if interrupts_paragraph(&line.text) {
                    break;
                }
            }
            j += 1;
        }
        let mut paragraph: Vec<&str> = lines[start..j].iter().map(|line| content(&line.text)).collect();

        // Link reference definitions at the start of the paragraph are consumed.
        if heading.is_none() {
            while let Some(first) = paragraph.first() {
                let Some((label, destination)) = parse_definition(first) else { break };
                self.definitions.entry(normalize_label(&label)).or_insert(destination);
                paragraph.remove(0);
            }
        }
        if !paragraph.is_empty() {
            let text = paragraph.iter().map(|line| line.trim_end_matches([' ', '\t'])).collect::<Vec<_>>();
            // A hard break needs the spaces at the end of a line: keep them for every line but the last.
            let mut joined = String::new();
            for (index, line) in paragraph.iter().enumerate() {
                if index > 0 {
                    joined.push('\n');
                }
                if index + 1 < paragraph.len() { joined.push_str(line) } else { joined.push_str(text[index]) }
            }
            match heading {
                Some(level) => {
                    let mut block = MarkdownBlock::new(MarkdownBlockKind::Heading, depth, quote);
                    block.level = level;
                    self.push(block, Some(joined));
                }
                None => self.push(MarkdownBlock::new(MarkdownBlockKind::Paragraph, depth, quote), Some(joined)),
            }
        }
        if heading.is_some() { j + 1 } else { j }
    }

    fn finish(&self, draft: Draft) -> MarkdownBlock {
        let mut block = draft.block;
        if let Some(text) = draft.inline {
            block.runs = self.runs(&text);
        }
        block
    }
}

fn last_is_fence_or_code(lines: &[Line]) -> bool {
    lines.iter().filter(|line| fence_start(&line.text).is_some()).count() % 2 == 1
}

/// A task list item starts with `[ ]` or `[x]` and a space: the box is the marker and not part of the text.
fn take_task_marker(text: &mut String) -> Option<bool> {
    let checked = match text.get(..3) {
        Some("[ ]") => false,
        Some("[x]" | "[X]") => true,
        _ => return None,
    };
    let rest = &text[3..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    *text = rest.trim_start_matches([' ', '\t']).to_string();
    Some(checked)
}

fn normalize_label(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// `[label]: destination "title"` on one line.
fn parse_definition(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix('[')?;
    let close = rest.find(']')?;
    let label = &rest[..close];
    if label.trim().is_empty() || label.starts_with('^') {
        return None;
    }
    let after = rest[close + 1..].strip_prefix(':')?.trim_start();
    let (destination, tail) = if let Some(inner) = after.strip_prefix('<') {
        let end = inner.find('>')?;
        (&inner[..end], &inner[end + 1..])
    } else {
        let end = after.find([' ', '\t']).unwrap_or(after.len());
        (&after[..end], &after[end..])
    };
    if destination.is_empty() {
        return None;
    }
    let tail = tail.trim();
    let title_ok = tail.is_empty()
        || (tail.len() >= 2
            && ((tail.starts_with('"') && tail.ends_with('"'))
                || (tail.starts_with('\'') && tail.ends_with('\''))
                || (tail.starts_with('(') && tail.ends_with(')'))));
    title_ok.then(|| (label.to_string(), unescape(destination)))
}

fn unescape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.peek().filter(|next| next.is_ascii_punctuation())
        {
            result.push(*next);
            chars.next();
        } else {
            result.push(c);
        }
    }
    result
}

// ====================================================================== inlines

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Code(String),
    Break(bool),
    Html(String),
    Autolink(String),
    Delim { ch: char, count: usize, original: usize, can_open: bool, can_close: bool },
    Open { image: bool, active: bool, source: usize },
    Emphasis { ch: char, count: usize, children: Vec<Node> },
    Link { url: String, image: bool, children: Vec<Node> },
}

#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
}

/// How many delimiter characters one emphasis takes: (minimum, maximum), the way Markdig's emphasis extras are set.
fn emphasis_range(ch: char) -> (usize, usize) {
    match ch {
        '*' | '_' | '~' => (1, 2),
        '^' => (1, 1),
        _ => (2, 2), // '+' and '='
    }
}

fn is_unicode_whitespace(c: Option<char>) -> bool {
    c.is_none_or(char::is_whitespace)
}

fn is_punctuation(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace() && !c.is_control()))
}

impl Parser<'_> {
    fn runs(&self, text: &str) -> Vec<MarkdownRun> {
        let nodes = self.inline_nodes(text);
        let mut runs = Vec::new();
        add_nodes(&nodes, &mut runs, Style::default(), None);
        runs
    }

    fn inline_nodes(&self, text: &str) -> Vec<Node> {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let at = |index: usize| chars.get(index).map(|(_, c)| *c);
        let byte = |index: usize| chars.get(index).map_or(text.len(), |(offset, _)| *offset);
        let mut nodes: Vec<Node> = Vec::new();
        let mut literal = String::new();
        let mut i = 0;

        macro_rules! flush {
            () => {
                if !literal.is_empty() {
                    nodes.push(Node::Text(std::mem::take(&mut literal)));
                }
            };
        }

        while i < chars.len() {
            let c = chars[i].1;
            match c {
                '\\' => match at(i + 1) {
                    Some(next) if next.is_ascii_punctuation() => {
                        literal.push(next);
                        i += 2;
                    }
                    Some('\n') => {
                        flush!();
                        nodes.push(Node::Break(true));
                        i += 2;
                        while matches!(at(i), Some(' ' | '\t')) {
                            i += 1;
                        }
                    }
                    _ => {
                        literal.push('\\');
                        i += 1;
                    }
                },
                '`' => {
                    let length = (i..chars.len()).take_while(|k| chars[*k].1 == '`').count();
                    match find_closing_backticks(&chars, i + length, length) {
                        Some(close) => {
                            flush!();
                            let raw = &text[byte(i + length)..byte(close)];
                            let mut code = raw.replace('\n', " ");
                            if code.starts_with(' ') && code.ends_with(' ') && !code.chars().all(|c| c == ' ') {
                                code = code[1..code.len() - 1].to_string();
                            }
                            nodes.push(Node::Code(code));
                            i = close + length;
                        }
                        None => {
                            literal.push_str(&"`".repeat(length));
                            i += length;
                        }
                    }
                }
                '*' | '_' | '~' | '^' | '+' | '=' => {
                    let length = (i..chars.len()).take_while(|k| chars[*k].1 == c).count();
                    let before = if i == 0 { None } else { at(i - 1) };
                    let after = at(i + length);
                    let left = !is_unicode_whitespace(after)
                        && (!is_punctuation(after) || is_unicode_whitespace(before) || is_punctuation(before));
                    let right = !is_unicode_whitespace(before)
                        && (!is_punctuation(before) || is_unicode_whitespace(after) || is_punctuation(after));
                    let (can_open, can_close) = if c == '_' {
                        (left && (!right || is_punctuation(before)), right && (!left || is_punctuation(after)))
                    } else {
                        (left, right)
                    };
                    flush!();
                    nodes.push(Node::Delim { ch: c, count: length, original: length, can_open, can_close });
                    i += length;
                }
                '[' => {
                    flush!();
                    nodes.push(Node::Open { image: false, active: true, source: byte(i + 1) });
                    i += 1;
                }
                '!' if at(i + 1) == Some('[') => {
                    flush!();
                    nodes.push(Node::Open { image: true, active: true, source: byte(i + 2) });
                    i += 2;
                }
                ']' => {
                    let opener = nodes.iter().rposition(|node| matches!(node, Node::Open { .. }));
                    let Some(o) = opener else {
                        literal.push(']');
                        i += 1;
                        continue;
                    };
                    flush!();
                    let Node::Open { image, active, source } = nodes[o] else { unreachable!() };
                    if !active {
                        nodes[o] = Node::Text(if image { "![".into() } else { "[".into() });
                        literal.push(']');
                        i += 1;
                        continue;
                    }
                    let after = byte(i + 1);
                    let label = &text[source..byte(i)];
                    match self.link_tail(text, after, label) {
                        Some((url, consumed_to)) => {
                            let inner: Vec<Node> = nodes.split_off(o + 1);
                            nodes.pop();
                            let children = process_emphasis(inner);
                            nodes.push(Node::Link { url, image, children });
                            if !image {
                                for node in nodes.iter_mut() {
                                    if let Node::Open { image: false, active, .. } = node {
                                        *active = false;
                                    }
                                }
                            }
                            i = chars.iter().position(|(offset, _)| *offset >= consumed_to).unwrap_or(chars.len());
                        }
                        None => {
                            nodes[o] = Node::Text(if image { "![".into() } else { "[".into() });
                            literal.push(']');
                            i += 1;
                        }
                    }
                }
                '<' => {
                    let rest = &text[byte(i)..];
                    if let Some(end) = autolink_end(rest) {
                        flush!();
                        nodes.push(Node::Autolink(rest[1..end - 1].to_string()));
                        i = advance(&chars, i, byte(i) + end);
                    } else if let Some(end) = inline_html_end(rest, 0) {
                        flush!();
                        nodes.push(Node::Html(rest[..end].to_string()));
                        i = advance(&chars, i, byte(i) + end);
                    } else {
                        literal.push('<');
                        i += 1;
                    }
                }
                '&' => {
                    let rest = &text[byte(i)..];
                    match decode_entity(rest) {
                        Some((decoded, length)) => {
                            literal.push_str(&decoded);
                            i = advance(&chars, i, byte(i) + length);
                        }
                        None => {
                            literal.push('&');
                            i += 1;
                        }
                    }
                }
                '\n' => {
                    // Two or more spaces before the line end make a hard break; the spaces never show.
                    let hard = literal.ends_with("  ");
                    while literal.ends_with([' ', '\t']) {
                        literal.pop();
                    }
                    if literal.is_empty()
                        && let Some(Node::Text(previous)) = nodes.last_mut()
                    {
                        let trailing = previous.len() - previous.trim_end_matches([' ', '\t']).len();
                        if trailing > 0 && previous.ends_with("  ") {
                            *previous = previous.trim_end_matches([' ', '\t']).to_string();
                        }
                    }
                    flush!();
                    nodes.push(Node::Break(hard));
                    i += 1;
                    while matches!(at(i), Some(' ' | '\t')) {
                        i += 1;
                    }
                }
                _ => {
                    if let Some((url, length)) = (nodes.iter().all(|node| !matches!(node, Node::Open { .. })))
                        .then(|| bare_link(text, byte(i), if i == 0 { None } else { at(i - 1) }))
                        .flatten()
                    {
                        flush!();
                        let shown = text[byte(i)..byte(i) + length].to_string();
                        nodes.push(Node::Link { url, image: false, children: vec![Node::Text(shown)] });
                        i = advance(&chars, i, byte(i) + length);
                    } else {
                        literal.push(c);
                        i += 1;
                    }
                }
            }
        }
        flush!();
        for node in nodes.iter_mut() {
            if let Node::Open { image, .. } = node {
                *node = Node::Text(if *image { "![".into() } else { "[".into() });
            }
        }
        process_emphasis(nodes)
    }

    /// After a `]`: an inline link `(destination "title")`, a full or collapsed reference, or a shortcut reference.
    /// The destination and the byte offset where the link ends.
    fn link_tail(&self, text: &str, after: usize, label: &str) -> Option<(String, usize)> {
        let rest = &text[after..];
        if rest.starts_with('(')
            && let Some((url, length)) = parse_inline_destination(&rest[1..])
        {
            return Some((url, after + 1 + length));
        }
        if rest.starts_with('[') {
            let close = rest.find(']')?;
            let reference = &rest[1..close];
            let key = if reference.trim().is_empty() { label } else { reference };
            return self.definitions.get(&normalize_label(key)).map(|url| (url.clone(), after + close + 1));
        }
        self.definitions.get(&normalize_label(label)).map(|url| (url.clone(), after))
    }
}

fn advance(chars: &[(usize, char)], from: usize, to_byte: usize) -> usize {
    chars[from..].iter().position(|(offset, _)| *offset >= to_byte).map_or(chars.len(), |position| from + position)
}

fn find_closing_backticks(chars: &[(usize, char)], from: usize, length: usize) -> Option<usize> {
    let mut k = from;
    while k < chars.len() {
        if chars[k].1 == '`' {
            let run = (k..chars.len()).take_while(|n| chars[*n].1 == '`').count();
            if run == length {
                return Some(k);
            }
            k += run;
        } else {
            k += 1;
        }
    }
    None
}

/// After `](`: a destination, an optional title and the closing parenthesis. The destination and how many bytes it
/// took (including the `)`).
fn parse_inline_destination(rest: &str) -> Option<(String, usize)> {
    let skip = |text: &str| text.len() - text.trim_start_matches([' ', '\t', '\n']).len();
    let mut at = skip(rest);
    let body = &rest[at..];
    let url;
    if let Some(inner) = body.strip_prefix('<') {
        let end = inner.find(['>', '\n', '<'])?;
        if !inner[end..].starts_with('>') {
            return None;
        }
        url = unescape(&inner[..end]);
        at += end + 2;
    } else {
        let mut depth = 0;
        let mut end = 0;
        let mut chars = body.char_indices().peekable();
        while let Some((index, c)) = chars.next() {
            match c {
                '\\' if chars.peek().is_some_and(|(_, next)| next.is_ascii_punctuation()) => {
                    chars.next();
                }
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = index;
                    break;
                }
                ')' => depth -= 1,
                c if c.is_whitespace() || c.is_control() => {
                    end = index;
                    break;
                }
                _ => {}
            }
            end = index + c.len_utf8();
        }
        url = unescape(&body[..end]);
        at += end;
    }
    at += skip(&rest[at..]);
    // An optional title.
    let tail = &rest[at..];
    if let Some(quote) = tail.chars().next().filter(|c| matches!(c, '"' | '\'' | '('))
        && at > 0
    {
        let closing = if quote == '(' { ')' } else { quote };
        let mut end = None;
        let mut escaped = false;
        for (index, c) in tail.char_indices().skip(1) {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == closing {
                end = Some(index);
                break;
            }
        }
        at += end? + 1;
        at += skip(&rest[at..]);
    }
    rest[at..].starts_with(')').then_some((url, at + 1))
}

/// `<scheme:path>` or `<user@host>`: the length including the brackets.
fn autolink_end(rest: &str) -> Option<usize> {
    let close = rest.find('>')?;
    let inner = &rest[1..close];
    if inner.is_empty() || inner.contains([' ', '\t', '\n', '<']) {
        return None;
    }
    if inner.split_once(':').is_some_and(|(scheme, _)| {
        (2..=32).contains(&scheme.len())
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    }) {
        return Some(close + 1);
    }
    let (local, domain) = inner.split_once('@')?;
    let local_ok =
        !local.is_empty() && local.chars().all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c));
    let domain_ok = !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !label.starts_with('-')
        });
    (local_ok && domain_ok).then_some(close + 1)
}

/// The end (a byte offset in `text`) of an inline HTML construct starting at `at`, which is a `<`.
fn inline_html_end(text: &str, at: usize) -> Option<usize> {
    let rest = &text[at..];
    let bytes = rest.as_bytes();
    if !rest.starts_with('<') || bytes.len() < 3 {
        return None;
    }
    if let Some(comment) = rest.strip_prefix("<!--") {
        return comment.find("-->").map(|end| at + 4 + end + 3);
    }
    if let Some(instruction) = rest.strip_prefix("<?") {
        return instruction.find("?>").map(|end| at + 2 + end + 2);
    }
    if let Some(data) = rest.strip_prefix("<![CDATA[") {
        return data.find("]]>").map(|end| at + 9 + end + 3);
    }
    if rest.starts_with("<!") && bytes[2].is_ascii_alphabetic() {
        return rest.find('>').map(|end| at + end + 1);
    }
    let closing = bytes[1] == b'/';
    let mut i = if closing { 2 } else { 1 };
    if !bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-') {
        i += 1;
    }
    if closing {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        return (bytes.get(i) == Some(&b'>')).then_some(at + i + 1);
    }
    loop {
        let space = i;
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        match bytes.get(i)? {
            b'>' => return Some(at + i + 1),
            b'/' if bytes.get(i + 1) == Some(&b'>') => return Some(at + i + 2),
            b if i > space && (b.is_ascii_alphabetic() || *b == b'_' || *b == b':') => {
                while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
                {
                    i += 1;
                }
                let mut j = i;
                while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                        j += 1;
                    }
                    match bytes.get(j)? {
                        quote @ (b'"' | b'\'') => {
                            let end = rest[j + 1..].find(*quote as char)?;
                            i = j + 1 + end + 1;
                        }
                        _ => {
                            let start = j;
                            while bytes.get(j).is_some_and(|b| !b.is_ascii_whitespace() && !b"\"'=<>`".contains(b)) {
                                j += 1;
                            }
                            if j == start {
                                return None;
                            }
                            i = j;
                        }
                    }
                }
            }
            _ => return None,
        }
    }
}

const ENTITIES: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("copy", "©"),
    ("reg", "®"),
    ("trade", "™"),
    ("hellip", "…"),
    ("mdash", "—"),
    ("ndash", "–"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("laquo", "«"),
    ("raquo", "»"),
    ("bull", "•"),
    ("middot", "·"),
    ("deg", "°"),
    ("plusmn", "±"),
    ("times", "×"),
    ("divide", "÷"),
    ("euro", "€"),
    ("pound", "£"),
    ("yen", "¥"),
    ("cent", "¢"),
    ("sect", "§"),
    ("para", "¶"),
    ("larr", "←"),
    ("rarr", "→"),
    ("uarr", "↑"),
    ("darr", "↓"),
];

/// `&name;`, `&#123;` or `&#x1F;`: the text and how many bytes it took.
fn decode_entity(rest: &str) -> Option<(String, usize)> {
    let end = rest.find(';')?;
    if !(2..=32).contains(&end) {
        return None;
    }
    let name = &rest[1..end];
    if let Some(number) = name.strip_prefix('#') {
        let value = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        let c = if value == 0 { '\u{fffd}' } else { char::from_u32(value).unwrap_or('\u{fffd}') };
        return Some((c.to_string(), end + 1));
    }
    ENTITIES.iter().find(|(entity, _)| *entity == name).map(|(_, text)| (text.to_string(), end + 1))
}

/// A bare `http://`, `https://`, `ftp://` or `www.` link at `at`, when a boundary comes before it. The link's URL and
/// the length of the text it covers.
fn bare_link(text: &str, at: usize, previous: Option<char>) -> Option<(String, usize)> {
    let rest = &text[at..];
    let first = rest.chars().next()?;
    if !matches!(first, 'h' | 'H' | 'f' | 'F' | 'w' | 'W') {
        return None;
    }
    if !previous.is_none_or(|c| c.is_whitespace() || matches!(c, '*' | '_' | '~' | '(')) {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let prefix = ["http://", "https://", "ftp://", "www."].into_iter().find(|prefix| lower.starts_with(prefix))?;
    let mut end = rest.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(rest.len());
    // Trailing punctuation and an unbalanced parenthesis are not part of the link.
    loop {
        let candidate = &rest[..end];
        let Some(last) = candidate.chars().last() else { break };
        let opens = candidate.matches('(').count();
        let closes = candidate.matches(')').count();
        if matches!(last, '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"' | ';')
            || (last == ')' && closes > opens)
        {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    if end <= prefix.len() || (prefix == "www." && !rest[prefix.len()..end].contains(|c: char| c.is_alphanumeric())) {
        return None;
    }
    let shown = &rest[..end];
    let url = if prefix == "www." { format!("http://{shown}") } else { shown.to_string() };
    Some((url, end))
}

/// Turns delimiter runs into emphasis (the CommonMark algorithm, with Markdig's emphasis extras) and the rest into text.
fn process_emphasis(nodes: Vec<Node>) -> Vec<Node> {
    let mut v = nodes;
    let mut c = 0;
    while c < v.len() {
        let Node::Delim { ch, count: closer_count, original: closer_original, can_open: closer_opens, can_close: true } =
            v[c]
        else {
            c += 1;
            continue;
        };
        let mut found = None;
        let mut o = c;
        while o > 0 {
            o -= 1;
            let Node::Delim {
                ch: opener_ch,
                count: opener_count,
                original: opener_original,
                can_open: true,
                can_close: opener_closes,
            } = v[o]
            else {
                continue;
            };
            if opener_ch != ch {
                continue;
            }
            // The rule of three, for the two emphasis characters of CommonMark.
            if matches!(ch, '*' | '_')
                && (opener_closes || closer_opens)
                && (opener_original + closer_original) % 3 == 0
                && !(opener_original % 3 == 0 && closer_original % 3 == 0)
            {
                continue;
            }
            let (min, max) = emphasis_range(ch);
            let used = max.min(opener_count).min(closer_count);
            if used < min {
                continue;
            }
            found = Some((o, used));
            break;
        }
        let Some((o, used)) = found else {
            c += 1;
            continue;
        };
        let children: Vec<Node> = v.drain(o + 1..c).map(delimiters_to_text).collect();
        v.insert(o + 1, Node::Emphasis { ch, count: used, children });
        let mut closer_index = o + 2;
        if let Node::Delim { count, .. } = &mut v[closer_index] {
            *count -= used;
        }
        if let Node::Delim { count, .. } = &mut v[o] {
            *count -= used;
        }
        if matches!(v[closer_index], Node::Delim { count: 0, .. }) {
            v.remove(closer_index);
        }
        if matches!(v[o], Node::Delim { count: 0, .. }) {
            v.remove(o);
            closer_index -= 1;
        }
        c = closer_index.min(v.len());
        if c > 0 && !matches!(v.get(c), Some(Node::Delim { .. })) {
            c += 0;
        }
    }
    let mut merged: Vec<Node> = Vec::with_capacity(v.len());
    for node in v.into_iter().map(delimiters_to_text) {
        match (merged.last_mut(), node) {
            (Some(Node::Text(previous)), Node::Text(next)) => previous.push_str(&next),
            (_, node) => merged.push(node),
        }
    }
    merged
}

fn delimiters_to_text(node: Node) -> Node {
    match node {
        Node::Delim { ch, count, .. } => Node::Text(ch.to_string().repeat(count)),
        other => other,
    }
}

/// The runs of a list of inline nodes (C#: `AddInlines`).
fn add_nodes(nodes: &[Node], runs: &mut Vec<MarkdownRun>, style: Style, link: Option<&str>) {
    let plain = |text: &str, code: bool| MarkdownRun {
        text: text.to_string(),
        bold: style.bold,
        italic: style.italic,
        code,
        strike: style.strike,
        link: link.map(String::from),
        line_break: false,
    };
    for node in nodes {
        match node {
            Node::Text(text) => runs.push(plain(text, false)),
            Node::Code(code) => runs.push(plain(code, true)),
            Node::Html(tag) => runs.push(plain(tag, true)),
            Node::Autolink(url) => {
                let mut run = plain(url, false);
                run.link = Some(url.clone());
                runs.push(run);
            }
            Node::Break(hard) => runs.push(MarkdownRun {
                text: if *hard { "\n".into() } else { " ".into() },
                line_break: *hard,
                ..Default::default()
            }),
            Node::Emphasis { ch, count, children } => {
                let next = match (*ch, *count) {
                    ('~', 2) => Style { strike: true, ..style },
                    ('*' | '_', 2..) => Style { bold: true, ..style },
                    ('*' | '_', _) => Style { italic: true, ..style },
                    // Subscript, superscript, inserted and marked keep the text plain.
                    _ => style,
                };
                add_nodes(children, runs, next, link);
            }
            Node::Link { url, image: true, children } => {
                let mut run = plain(&format!("[{}]", literal_text(children)), false);
                run.link = Some(url.clone());
                runs.push(run);
            }
            Node::Link { url, children, .. } => add_nodes(children, runs, style, Some(url)),
            Node::Delim { .. } | Node::Open { .. } => {}
        }
    }
}

/// The text of the literal descendants (C#: `TextOf`; code spans are not literals).
fn literal_text(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|node| match node {
            Node::Text(text) => text.clone(),
            Node::Emphasis { children, .. } | Node::Link { children, .. } => literal_text(children),
            _ => String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs_of(text: &str) -> Vec<MarkdownRun> {
        let blocks = CommitMarkdown::parse(text);
        assert_eq!(blocks.len(), 1, "{blocks:#?}");
        blocks[0].runs.clone()
    }

    fn text_of(runs: &[MarkdownRun]) -> String {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    // C#: CommitMarkdownTests.Strikethrough_is_strikethrough_not_bold_or_italic.
    #[test]
    fn strikethrough_is_strikethrough_not_bold_or_italic() {
        let runs = runs_of("Keep ~~this~~ out, **bold**, *italic* and `code`.");
        assert!(runs.iter().any(|run| run.text == "this" && run.strike && !run.bold && !run.italic));
        assert!(runs.iter().any(|run| run.text == "bold" && run.bold));
        assert!(runs.iter().any(|run| run.text == "italic" && run.italic));
        assert!(runs.iter().any(|run| run.text == "code" && run.code));
    }

    // C#: CommitMarkdownTests.Escapes_render_as_literal_characters.
    #[test]
    fn escapes_render_as_literal_characters() {
        let runs = runs_of(r"A \*literal\* star");
        assert_eq!(text_of(&runs), "A *literal* star");
        assert!(runs.iter().all(|run| !run.italic));
    }

    // C#: CommitMarkdownTests.Headings_keep_their_level_and_lists_their_numbers.
    #[test]
    fn headings_keep_their_level_and_lists_their_numbers() {
        let blocks = CommitMarkdown::parse(
            "### Three\n\n5. five\n6. six\n\n- bullet\n  - nested\n\n> quoted\n\n```\ncode\n```\n\n---",
        );
        assert_eq!(blocks[0].level, 3);
        let numbers: Vec<&str> =
            blocks.iter().filter_map(|block| block.marker.as_deref()).filter(|marker| marker.ends_with('.')).collect();
        assert_eq!(numbers, ["5.", "6."]);
        assert!(blocks.iter().any(|block| block.kind == MarkdownBlockKind::ListItem && block.depth == 1));
        assert!(blocks.iter().any(|block| block.kind == MarkdownBlockKind::Paragraph && block.quote_depth == 1));
        assert!(
            blocks.iter().any(|block| block.kind == MarkdownBlockKind::Code && block.text.as_deref() == Some("code"))
        );
        assert!(blocks.iter().any(|block| block.kind == MarkdownBlockKind::Rule));
    }

    // C#: CommitMarkdownTests.Tables_and_html_show_the_source_as_written.
    #[test]
    fn tables_and_html_show_the_source_as_written() {
        let source = "| a | b |\n| - | - |\n| 1 | 2 |";
        let blocks = CommitMarkdown::parse(source);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, MarkdownBlockKind::Raw);
        assert_eq!(blocks[0].text.as_deref(), Some(source));

        let html = "<div>\n<b>kept</b>\n</div>\n\nafter";
        let blocks = CommitMarkdown::parse(html);
        assert_eq!(blocks[0].kind, MarkdownBlockKind::Raw);
        assert_eq!(blocks[0].text.as_deref(), Some("<div>\n<b>kept</b>\n</div>"));
        assert_eq!(text_of(&blocks[1].runs), "after");
    }

    #[test]
    fn nested_emphasis_and_strong_follow_the_delimiter_rules() {
        let runs = runs_of("***both*** and **bold *and italic* inside** and snake_case_word");
        assert!(runs.iter().any(|run| run.text == "both" && run.bold && run.italic));
        assert!(runs.iter().any(|run| run.text == "and italic" && run.bold && run.italic));
        assert!(runs.iter().any(|run| run.text.contains("snake_case_word") && !run.italic));
        assert_eq!(text_of(&runs), "both and bold and italic inside and snake_case_word");
        // Unmatched delimiters stay as written.
        assert_eq!(text_of(&runs_of("2 * 3 and a_b and ~one tilde")), "2 * 3 and a_b and ~one tilde");
    }

    #[test]
    fn links_images_autolinks_and_bare_urls() {
        let runs = runs_of(
            "See [the docs](https://example.com/docs \"title\") and ![logo](logo.png) or <https://example.com/a>.",
        );
        assert!(
            runs.iter().any(|run| run.text == "the docs" && run.link.as_deref() == Some("https://example.com/docs"))
        );
        assert!(runs.iter().any(|run| run.text == "[logo]" && run.link.as_deref() == Some("logo.png")));
        assert!(
            runs.iter()
                .any(|run| run.text == "https://example.com/a" && run.link.as_deref() == Some("https://example.com/a"))
        );

        let bare = runs_of("Visit https://example.com/x, or www.example.com.");
        assert!(
            bare.iter()
                .any(|run| run.text == "https://example.com/x" && run.link.as_deref() == Some("https://example.com/x"))
        );
        assert!(
            bare.iter()
                .any(|run| run.text == "www.example.com" && run.link.as_deref() == Some("http://www.example.com"))
        );
        assert_eq!(text_of(&bare), "Visit https://example.com/x, or www.example.com.");

        // A reference link and a failed one.
        let reference = CommitMarkdown::parse("[spec][s] and [unknown] and [x](\n\n[s]: https://example.com/spec");
        assert_eq!(reference.len(), 1);
        assert!(
            reference[0]
                .runs
                .iter()
                .any(|run| run.text == "spec" && run.link.as_deref() == Some("https://example.com/spec"))
        );
        assert_eq!(text_of(&reference[0].runs), "spec and [unknown] and [x](");
    }

    #[test]
    fn breaks_entities_and_inline_html() {
        let runs = runs_of("one  \ntwo\nthree\\\nfour &amp; &copy; &#65; <b>x</b>");
        assert!(runs.iter().any(|run| run.line_break && run.text == "\n"));
        assert_eq!(runs.iter().filter(|run| run.line_break).count(), 2);
        assert!(runs.iter().any(|run| run.text == " " && !run.line_break));
        assert!(runs.iter().any(|run| run.code && run.text == "<b>"));
        assert!(text_of(&runs).contains("& © A "));
    }

    #[test]
    fn code_spans_and_fences() {
        let runs = runs_of("Use ``a ` b`` and ` x `.");
        assert!(runs.iter().any(|run| run.code && run.text == "a ` b"));
        assert!(runs.iter().any(|run| run.code && run.text == "x"));
        let blocks = CommitMarkdown::parse("~~~rust\nfn main() {}\n\n    indented\n~~~\n\n    plain\n    code");
        assert_eq!(blocks[0].text.as_deref(), Some("fn main() {}\n\n    indented"));
        assert_eq!(blocks[1].text.as_deref(), Some("plain\ncode"));
    }

    #[test]
    fn lists_nest_number_and_carry_task_boxes() {
        let blocks =
            CommitMarkdown::parse("1. one\n   - inner a\n   - inner b\n2. two\n\n- [ ] todo\n- [x] done\n* other list");
        let items: Vec<(usize, &str, String)> = blocks
            .iter()
            .filter(|block| block.kind == MarkdownBlockKind::ListItem)
            .map(|block| (block.depth, block.marker.as_deref().unwrap(), text_of(&block.runs)))
            .collect();
        assert_eq!(
            items,
            vec![
                (0, "1.", "one".to_string()),
                (1, "◦", "inner a".to_string()),
                (1, "◦", "inner b".to_string()),
                (0, "2.", "two".to_string()),
                (0, "☐", "todo".to_string()),
                (0, "☑", "done".to_string()),
                (0, "•", "other list".to_string()),
            ]
        );
    }

    #[test]
    fn headings_setext_quotes_and_definitions() {
        let blocks = CommitMarkdown::parse(
            "Title\n=====\n\nSub\n---\n\n## Closed ##\n\n> a\n> b\n> > deep\n\n[def]: /url\ntext",
        );
        assert_eq!(
            (blocks[0].kind, blocks[0].level, text_of(&blocks[0].runs).as_str()),
            (MarkdownBlockKind::Heading, 1, "Title")
        );
        assert_eq!((blocks[1].level, text_of(&blocks[1].runs).as_str()), (2, "Sub"));
        assert_eq!((blocks[2].level, text_of(&blocks[2].runs).as_str()), (2, "Closed"));
        assert_eq!(blocks[3].quote_depth, 1);
        assert_eq!(text_of(&blocks[3].runs), "a b");
        assert_eq!((blocks[4].quote_depth, text_of(&blocks[4].runs).as_str()), (2, "deep"));
        // The definition is not shown; the text after it is.
        assert_eq!(text_of(&blocks.last().unwrap().runs), "text");
    }

    #[test]
    fn markdig_extras_drop_their_delimiters_and_keep_the_text_plain() {
        let runs = runs_of("H~2~O and x^2^ and ++ins++ and ==mark==");
        assert_eq!(text_of(&runs), "H2O and x2 and ins and mark");
        assert!(runs.iter().all(|run| !run.strike && !run.bold && !run.italic));
    }

    #[test]
    fn empty_input_and_cancellation() {
        assert!(CommitMarkdown::parse("").is_empty());
        assert!(CommitMarkdown::parse("  \n\n").is_empty());
        assert!(CommitMarkdown::parse_cancellable("a\n\nb", &|| true).is_none());
        let blocks = CommitMarkdown::parse_cancellable("a\n\nb", &|| false).unwrap();
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn crlf_text_and_raw_spans_in_containers() {
        let blocks = CommitMarkdown::parse("a\r\nb\r\n\r\n| x | y |\r\n|---|---|\r\n| 1 | 2 |\r\n");
        assert_eq!(text_of(&blocks[0].runs), "a b");
        assert_eq!(blocks[1].text.as_deref(), Some("| x | y |\r\n|---|---|\r\n| 1 | 2 |"));
        let quoted = CommitMarkdown::parse("> | x | y |\n> |---|---|\n> | 1 | 2 |");
        assert_eq!((quoted[0].kind, quoted[0].quote_depth), (MarkdownBlockKind::Raw, 1));
        assert_eq!(quoted[0].text.as_deref(), Some("| x | y |\n> |---|---|\n> | 1 | 2 |"));
    }
}
