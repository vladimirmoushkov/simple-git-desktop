//! The search in History, in `git log`'s own options: what the app finds for a text is what Git finds with these.

use std::path::Path;

/// The options and the start of the walk for `search` in the commits of `tip`. A commit ID finds that commit. Otherwise
/// every word has to be in the message, in any case and, from four letters on, also with one typing mistake. A text without
/// a word is searched for as it is.
pub fn search_words(repo: &Path, tip: &str, search: &str) -> Vec<String> {
    let search = search.trim();
    if search.is_empty() {
        return vec![tip.to_string()];
    }
    let hexadecimal = (4..=64).contains(&search.len()) && search.chars().all(|c| c.is_ascii_hexdigit());
    // (a short number is a word, not a commit)
    if hexadecimal
        && (search.len() >= 7 || search.chars().any(|c| c.is_ascii_alphabetic()))
        && let Some(id) = super::oracle::id(repo, &format!("{search}^{{commit}}"))
    {
        return vec!["--max-count=1".into(), id];
    }
    let mut words: Vec<&str> = Vec::new();
    for word in search.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|word| !word.is_empty()) {
        if !words.iter().any(|seen| seen.to_lowercase() == word.to_lowercase()) {
            words.push(word);
        }
    }
    words.truncate(12);
    let mut options: Vec<String> = match words.is_empty() {
        true => vec!["--fixed-strings".into(), "--regexp-ignore-case".into(), format!("--grep={search}")],
        false => vec!["--extended-regexp".into(), "--regexp-ignore-case".into(), "--all-match".into()],
    };
    options.extend(words.iter().map(|word| format!("--grep={}", with_one_mistake(word))));
    options.push(tip.to_string());
    options
}

/// The word itself anywhere, or as a word of its own with one letter wrong, missing, too many, or two exchanged.
fn with_one_mistake(word: &str) -> String {
    if !(4..=24).contains(&word.len()) || !word.chars().all(|c| c.is_ascii_alphabetic()) {
        return word.to_string();
    }
    let any = "[[:alpha:]]";
    let mut forms: Vec<String> = Vec::new();
    let mut add = |form: String| {
        if !forms.contains(&form) {
            forms.push(form);
        }
    };
    for at in 0..word.len() {
        let (before, from) = word.split_at(at);
        let (letter, after) = from.split_at(1);
        // wrong or missing; one too many in front of it; exchanged with the next
        add(format!("{before}{any}?{after}"));
        add(format!("{before}{any}{from}"));
        if let Some(next) = after.get(..1) {
            add(format!("{before}{next}{letter}{}", &after[1..]));
        }
    }
    add(format!("{word}{any}"));
    format!("({word}|(^|[^[:alnum:]_])({})([^[:alnum:]_]|$))", forms.join("|"))
}
