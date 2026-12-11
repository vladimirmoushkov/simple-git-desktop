//! Highlight queries: where a language has one, a tree-sitter query names the tokens (keyword, string, type …) and
//! this module maps its capture names to `Class`. The kind rules in `syntax_service.rs` stay as the fallback for a
//! language without a query (or whose query does not compile against the grammar).
//!
//! The queries are the grammar crates' own (MIT) where they ship one, plus the small supplements in `queries/`
//! (calls, attributes), and Zed's (GPL-3.0-or-later, as this project is) where the crate has none. Zed's are noted in
//! their files.
//!
//! Painting: captures are sorted outermost first (start, then longer first, then pattern order) and painted into one
//! byte per source byte, so an inner capture overrides the one around it and, for the same node, the later pattern
//! wins, as in tree-sitter's own highlighter. Unmapped names paint nothing.

use std::sync::OnceLock;

use tree_sitter::{Language, Query, QueryCursor, StreamingIterator, Tree};

use super::Class;
use super::languages::{LANG_COUNT, Lang};

/// A compiled query and the class of each of its captures (None: the capture is ignored).
struct Compiled {
    query: Query,
    classes: Vec<Option<Class>>,
}

static QUERIES: [OnceLock<Option<Compiled>>; LANG_COUNT] = [const { OnceLock::new() }; LANG_COUNT];

fn compiled(lang: Lang) -> Option<&'static Compiled> {
    QUERIES[lang as usize]
        .get_or_init(|| {
            let source = lang.query_source()?;
            let language: Language = lang.language();
            match Query::new(&language, &source) {
                Ok(query) => {
                    let classes = query.capture_names().iter().map(|name| capture_class(name, lang)).collect();
                    Some(Compiled { query, classes })
                }
                Err(error) => {
                    log::warn!("syntax: the {lang:?} highlight query does not compile: {error}");
                    None
                }
            }
        })
        .as_ref()
}

/// Whether `lang` colours through a query (false: the kind rules).
#[cfg(test)]
pub(super) fn has_query(lang: Lang) -> bool {
    compiled(lang).is_some()
}

/// The class a capture name stands for (None: ignored, so the capture paints nothing). Names are tree-sitter's
/// (`@string.escape`), Zed's and the older nvim-treesitter ones (`@text.title`, `@conditional`).
pub(super) fn capture_class(name: &str, lang: Lang) -> Option<Class> {
    if name.starts_with('_') {
        return None;
    }
    let head = name.split('.').next().unwrap_or(name);
    let class = match head {
        "comment" => Class::Comment,
        "string" => {
            if name == "string.special.key" {
                return key_class(lang);
            }
            Class::String
        }
        "escape" | "character" => Class::String,
        "number" | "float" => Class::Number,
        "boolean" | "keyword" | "conditional" | "repeat" | "include" | "exception" | "storageclass" | "preproc"
        | "define" | "storage" => Class::Keyword,
        "constant" => match name {
            "constant.builtin" | "constant.language" => Class::Keyword,
            "constant.numeric" => Class::Number,
            _ => Class::Plain,
        },
        "variable" => match name {
            "variable.builtin" | "variable.special" | "variable.language" => Class::Keyword,
            _ => Class::Plain,
        },
        "property" => key_class(lang)?,
        "type" | "constructor" | "enum" | "class" | "interface" | "struct" | "namespace" | "module" | "attribute" => {
            Class::Type
        }
        "function" | "method" | "macro" => Class::Function,
        "tag" => match name {
            "tag" | "tag.builtin" => Class::Tag,
            _ => Class::Plain,
        },
        "title" => Class::Keyword,
        "text" => match name {
            "text.title" => Class::Keyword,
            "text.literal" | "text.uri" => Class::String,
            _ => Class::Plain,
        },
        "markup" => {
            if name.starts_with("markup.heading") {
                Class::Keyword
            } else if name.starts_with("markup.raw") || name.starts_with("markup.link.url") {
                Class::String
            } else {
                Class::Plain
            }
        }
        "link_uri" => Class::String,
        "operator" | "punctuation" | "delimiter" | "label" | "variant" | "embedded" | "emphasis" | "link_text"
        | "parameter" => Class::Plain,
        _ => return None,
    };
    Some(class)
}

/// What a property or key reads as: JSON, TOML and INI keys as names (as the C# app's `support.type.property-name`),
/// YAML keys as tags (`entity.name.tag.yaml`), the properties of code stay plain.
fn key_class(lang: Lang) -> Option<Class> {
    match lang {
        Lang::Json | Lang::Toml | Lang::Ini => Some(Class::Type),
        Lang::Yaml => Some(Class::Tag),
        _ => Some(Class::Plain),
    }
}

/// Paints the query's captures into `paint` (one class byte per source byte). Returns false when `lang` has no
/// usable query, and nothing was painted.
pub(super) fn paint(lang: Lang, tree: &Tree, text: &[u8], paint: &mut [u8]) -> bool {
    let Some(compiled) = compiled(lang) else { return false };
    let mut cursor = QueryCursor::new();
    // (start, end, pattern, class)
    let mut found: Vec<(usize, usize, usize, Class)> = Vec::new();
    let mut captures = cursor.captures(&compiled.query, tree.root_node(), text);
    while let Some((matched, index)) = captures.next() {
        let capture = matched.captures[*index];
        let Some(class) = compiled.classes[capture.index as usize] else { continue };
        let node = capture.node;
        let (start, end) = (node.start_byte(), node.end_byte());
        if end > start && end <= paint.len() {
            found.push((start, end, matched.pattern_index, class));
        }
    }
    found.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    for (start, end, _, class) in found {
        paint[start..end].fill(class as u8);
    }
    true
}
