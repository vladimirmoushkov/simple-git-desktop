//! What Git keeps of a text it writes into a line of its own: a name or an e-mail address between `<` and `>`, the reason
//! of a reflog entry behind a tab. The cases, held against Git, are in `tests/native_sheet_identity.rs`.

/// `text` as the name or the address of a person. `<`, `>` and a line end would break the line they stand in, so they are
/// left out everywhere; blanks, control characters and the marks that come with a quoted or listed name are only taken
/// off both ends. A dot stays ("John Smith Jr."). The result can be empty: whoever asks has to refuse that.
pub(crate) fn person(text: &str) -> String {
    let kept: String = text.chars().filter(|c| !matches!(c, '<' | '>' | '\n')).collect();
    kept.trim_matches(|c| c <= ' ' || matches!(c, ',' | ':' | ';' | '"' | '\'' | '\\')).to_string()
}

/// `text` as the reason of a reflog entry, which is one line: blanks and line ends become one space where they stand
/// between words, and nothing at either end. (A vertical tab or a form feed is no blank here.)
pub(crate) fn reason(text: &str) -> String {
    let words = text.split([' ', '\t', '\r', '\n']).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ")
}
