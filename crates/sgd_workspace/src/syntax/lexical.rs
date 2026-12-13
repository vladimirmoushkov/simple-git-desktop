//! Lexical fallbacks for the diff's syntax service (C# `Syntax/SyntaxService.cs` uses TextMate).
//! These languages lack a compatible tree-sitter grammar. Paint the common constructs in a single
//! pass with no parse tree or token list. Like the query path, all offsets are UTF-8 bytes and
//! the shared service enforces line limits, expands tabs and checks the resulting spans.

use super::Class;
use super::languages::Lang;

pub(super) fn paint(text: &str, lang: Lang, paint: &mut [u8]) {
    match lang {
        Lang::Csv => csv(text, paint),
        Lang::Latex => latex(text, paint),
        _ => code(text, lang, paint),
    }
}

/// Consume a whole quoted token so its contents cannot start another token. CSV and Vim
/// single-quoted strings escape their delimiter by doubling it. Only slice at ASCII delimiters.
fn quoted(text: &str, doubled: bool, multiline: bool) -> usize {
    let bytes = text.as_bytes();
    let quote = bytes[0];
    let mut at = 1;
    while at < bytes.len() {
        let c = bytes[at];
        if !multiline && matches!(c, b'\r' | b'\n') {
            break;
        }
        at += 1;
        if c == quote {
            if !doubled || bytes.get(at) != Some(&quote) {
                break;
            }
            at += 1;
        } else if c == b'\\' && !doubled && at < bytes.len() {
            at += 1;
        }
    }
    at
}

fn csv(text: &str, paint: &mut [u8]) {
    let mut at = text.len() - text.trim_start_matches('\u{feff}').len();
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with('"') {
            let end = at + quoted(rest, true, true);
            paint[at..end].fill(Class::String as u8);
            at = end;
        } else {
            let len = rest.find([',', '\n', '\r']).unwrap_or(rest.len());
            let value = rest[..len].trim_ascii();
            let numeric = value.bytes().any(|b| b.is_ascii_digit()) && value.parse::<f64>().is_ok();
            let class = if numeric { Class::Number } else { Class::String };
            paint[at..at + len].fill(class as u8);
            at += len;
        }
        if matches!(text.as_bytes().get(at), Some(b',' | b'\r' | b'\n')) {
            at += 1;
        }
    }
}

fn latex(text: &str, paint: &mut [u8]) {
    let mut at = 0;
    while let Some(skip) = text[at..].find(['\\', '%']) {
        at += skip;
        let rest = &text[at..];
        if rest.starts_with('%') {
            let end = at + line_len(rest);
            paint[at..end].fill(Class::Comment as u8);
            at = end;
            continue;
        }
        let name = rest[1..].bytes().take_while(|c| c.is_ascii_alphabetic() || *c == b'@').count();
        if name == 0 {
            // Escaped punctuation, e.g. \% or \\, consumes one full character.
            let end = at + 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            paint[at..end].fill(Class::String as u8);
            at = end;
            continue;
        }
        let end = at + 1 + name;
        paint[at..end].fill(Class::Keyword as u8);
        at = end;
        if &rest[1..=name] == "verb" {
            at += usize::from(text[at..].starts_with('*'));
            let body = &text[at..];
            if let Some(delimiter) = body.chars().next().filter(|c| !c.is_whitespace()) {
                let width = delimiter.len_utf8();
                let len = body[width..].find([delimiter, '\r', '\n']).map_or(body.len(), |i| {
                    let end = width + i;
                    if body[end..].starts_with(delimiter) { end + width } else { end }
                });
                paint[at..at + len].fill(Class::String as u8);
                at += len;
            }
        }
    }
}

fn line_len(text: &str) -> usize {
    text.find(['\r', '\n']).unwrap_or(text.len())
}

fn name_len(text: &str, hyphens: bool) -> usize {
    text.find(|c: char| !(c.is_alphanumeric() || c == '_' || (hyphens && c == '-'))).unwrap_or(text.len())
}

fn number_len(text: &str) -> usize {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let mut end = digits(text);
    if text[end..].starts_with('.') && text.as_bytes().get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1 + digits(&text[end + 1..]);
    }
    if text[end..].starts_with(['e', 'E']) {
        let exponent = end + 1 + usize::from(text[end + 1..].starts_with(['+', '-']));
        let n = digits(&text[exponent..]);
        if n > 0 {
            end = exponent + n;
        }
    }
    end
}

fn word_class(lang: Lang, word: &str, previous: &str, tail: &str) -> Class {
    use Class::{Function, Keyword, Plain, Type};
    match lang {
        Lang::Perl if previous == "sub" => Function,
        Lang::Perl => match word {
            "use" | "no" | "require" | "package" | "sub" | "my" | "our" | "local" | "state" | "if" | "unless"
            | "elsif" | "else" | "while" | "until" | "for" | "foreach" | "last" | "next" | "redo" | "return" | "do"
            | "given" | "when" | "and" | "or" | "not" | "eq" | "ne" | "undef" => Keyword,
            "print" | "printf" | "say" | "die" | "warn" | "shift" | "push" | "pop" | "map" | "grep" | "split"
            | "join" | "chomp" | "defined" | "open" | "close" | "length" => Function,
            _ if tail.starts_with('(') => Function,
            _ => Plain,
        },
        Lang::Fish if previous == "function" => Function,
        Lang::Fish => match word {
            "function" | "end" | "if" | "else" | "switch" | "case" | "for" | "in" | "while" | "return" | "begin"
            | "break" | "continue" | "and" | "or" | "not" | "set" | "source" | "command" => Keyword,
            "echo" | "printf" | "test" | "read" | "string" | "math" | "count" | "contains" | "status" => Function,
            _ => Plain,
        },
        Lang::Vim => match word {
            "let" | "const" | "var" | "def" | "enddef" | "function" | "endfunction" | "call" | "set" | "setlocal"
            | "if" | "elseif" | "else" | "endif" | "for" | "in" | "endfor" | "while" | "endwhile" | "return"
            | "echo" | "execute" | "autocmd" | "augroup" | "nnoremap" | "syntax" | "vim9script" => Keyword,
            _ if tail.starts_with('(') => Function,
            _ => Plain,
        },
        Lang::Scss | Lang::Less if tail.starts_with('(') => Function,
        Lang::Scss | Lang::Less if previous == "." || tail.starts_with(':') => Type,
        Lang::Scss | Lang::Less if matches!(word, "true" | "false" | "null" | "and" | "or" | "not") => Keyword,
        _ => Plain,
    }
}

fn code(text: &str, lang: Lang, paint: &mut [u8]) {
    let style = matches!(lang, Lang::Scss | Lang::Less);
    let mut previous = "";
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let c = rest.as_bytes()[0];
        if c.is_ascii_whitespace() {
            if c == b'\n' {
                previous = "";
            }
            at += 1;
            continue;
        }
        let boundary = at == 0 || text.as_bytes()[at - 1].is_ascii_whitespace();
        let comment = match lang {
            Lang::Perl => c == b'#' && (boundary || previous != "$"),
            Lang::Fish => c == b'#' && boundary,
            // A double quote in an expression starts a string. At a command boundary
            // and after an expression it introduces a comment instead.
            Lang::Vim => {
                (c == b'#' && boundary)
                    || (c == b'"'
                        && !matches!(previous, "=" | "(" | "[" | "{" | "," | ":" | "." | "echo" | "return" | "execute"))
            }
            _ => rest.starts_with("//") && !matches!(previous, ":" | "("),
        };
        let (len, class) = if comment {
            (line_len(rest), Class::Comment)
        } else if style && let Some(body) = rest.strip_prefix("/*") {
            (body.find("*/").map_or(rest.len(), |end| end + 4), Class::Comment)
        } else if matches!(c, b'\'' | b'"') || (lang == Lang::Perl && c == b'`') {
            (quoted(rest, lang == Lang::Vim && c == b'\'', matches!(lang, Lang::Perl | Lang::Fish)), Class::String)
        } else if c == b'\\' {
            (1 + rest[1..].chars().next().map_or(0, char::len_utf8), Class::Plain)
        } else if style && c == b'#' {
            let name = &rest[1..1 + name_len(&rest[1..], true)];
            let hex = matches!(name.len(), 3 | 4 | 6 | 8) && name.bytes().all(|b| b.is_ascii_hexdigit());
            (name.len() + 1, if hex { Class::Number } else { Class::Type })
        } else if style && c == b'@' {
            let len = 1 + name_len(&rest[1..], true);
            let keyword = lang == Lang::Scss
                || matches!(&rest[..len], "@import" | "@media" | "@supports" | "@keyframes" | "@font-face");
            (len, if keyword { Class::Keyword } else { Class::Type })
        } else if (c == b'$' && lang != Lang::Less) || (lang == Lang::Perl && matches!(c, b'@' | b'%')) {
            let len = 1 + name_len(&rest[1..], style);
            (len, if len > 1 { Class::Type } else { Class::Plain })
        } else if style && c == b'-' && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            (1 + number_len(&rest[1..]), Class::Number)
        } else if c.is_ascii_digit() || (style && c == b'.' && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit)) {
            (number_len(rest), Class::Number)
        } else {
            let len = name_len(rest, style || lang == Lang::Fish);
            if len > 0 {
                let tail = rest[len..].trim_start_matches([' ', '\t']);
                (len, word_class(lang, &rest[..len], previous, tail))
            } else {
                (rest.chars().next().unwrap().len_utf8(), Class::Plain)
            }
        };
        previous = &rest[..len];
        paint[at..at + len].fill(class as u8);
        at += len;
    }
}
