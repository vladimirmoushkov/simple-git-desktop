//! Git's conversion of working-file content on its way into the repository (convert.c `convert_to_git`, the end-of-line
//! part): what `git diff` compares an untracked, a conflicted or an edited file's working side as. Used by the
//! in-process patch routes that read a working file themselves.
//!
//! What is reproduced: `core.autocrlf` (`true`, `input`, `false`), the `text`, `-text`, `text=auto` and `eol=lf|crlf`
//! attributes, the "does the file in the index already have a CR" rule (`has_crlf_in_index`), and Git's binary test for
//! `auto` (`gather_stats`, `convert_is_binary`). What is not: `core.safecrlf=true` (Git dies there, the caller declines),
//! `ident`, `filter` and `working-tree-encoding` attributes (never "simple", declined by the attribute guard first).
//!
//! The functions here answer None where they cannot vouch for Git's result: the caller then declines, and never shows
//! an unconverted side as if it were the converted one.

use crate::index::IndexFile;
use git2::{Oid, Repository};
use std::borrow::Cow;

/// `core.autocrlf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutoCrlf {
    False,
    True,
    Input,
}

/// What Git does to the content of one path on its way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    /// No conversion (`-text`, or no attribute with `core.autocrlf=false`).
    Verbatim,
    /// `text`, `eol=...`, `text=input`: convert whatever has CRLF.
    Text,
    /// `text=auto`, or `core.autocrlf` without an attribute: convert unless the content looks binary or the index
    /// already holds a CR for the path.
    Auto,
}

/// `core.autocrlf` of `config`. None for a value Git would reject.
pub(super) fn autocrlf(config: &git2::Config) -> Option<AutoCrlf> {
    let Ok(entry) = config.get_entry("core.autocrlf") else { return Some(AutoCrlf::False) };
    // `[core] autocrlf` with no value is true. (Reading such an entry's value panics: ask `has_value` first. `value`
    // returns an Option in git2 0.20 and a Result in 0.21, so the bytes are decoded here.)
    if !entry.has_value() {
        return Some(AutoCrlf::True);
    }
    match std::str::from_utf8(entry.value_bytes()).ok() {
        None => None,
        Some(value) if value.eq_ignore_ascii_case("input") => Some(AutoCrlf::Input),
        Some(_) => match config.get_bool("core.autocrlf") {
            Ok(true) => Some(AutoCrlf::True),
            Ok(false) => Some(AutoCrlf::False),
            Err(_) => None,
        },
    }
}

/// True when `core.safecrlf` is `true`: Git then refuses (dies) where a round trip would change the file, which the
/// in-process routes do not reproduce. `warn` (the default when unset) and `false` print the same patch. None for a
/// value Git would reject.
pub(super) fn safecrlf_dies(config: &git2::Config) -> Option<bool> {
    let Ok(entry) = config.get_entry("core.safecrlf") else { return Some(false) };
    if !entry.has_value() {
        return Some(true);
    }
    match std::str::from_utf8(entry.value_bytes()).ok() {
        None => None,
        Some(value) if value.eq_ignore_ascii_case("warn") => Some(false),
        Some(_) => config.get_bool("core.safecrlf").ok(),
    }
}

/// The conversion Git applies to `path` (convert.c `convert_attrs`, to-repository direction). None for an attribute
/// value or a configuration the in-process routes do not reproduce.
pub(super) fn action_for(repo: &Repository, config: &git2::Config, path: &str) -> Option<Action> {
    use git2::AttrValue;
    let flags = git2::AttrCheckFlags::FILE_THEN_INDEX;
    let value = |name: &str| -> Option<AttrValue<'_>> {
        let bytes = repo.get_attr_bytes(std::path::Path::new(path), name, flags).ok()?;
        Some(AttrValue::from_bytes(bytes))
    };
    // `ident` and `filter` (and `working-tree-encoding`) change the content when they are set to something; unset
    // (`-ident`, which libgit2's `binary` macro sets) is the same as absent.
    for name in ["ident", "filter", "working-tree-encoding"] {
        if !matches!(value(name)?, AttrValue::Unspecified | AttrValue::False) {
            return None;
        }
    }
    // The historical `crlf` attribute counts only where `text` says nothing (convert.c `convert_attrs`).
    if matches!(value("text")?, AttrValue::Unspecified) && !matches!(value("crlf")?, AttrValue::Unspecified) {
        return None;
    }
    let mut action = match value("text")? {
        AttrValue::True => Some(Action::Text),
        AttrValue::False => Some(Action::Verbatim),
        AttrValue::Unspecified => None,
        AttrValue::String("auto") => Some(Action::Auto),
        AttrValue::String("input") => Some(Action::Text),
        _ => return None,
    };
    if action != Some(Action::Verbatim) {
        match value("eol")? {
            AttrValue::String("lf") | AttrValue::String("crlf") => {
                action = Some(if action == Some(Action::Auto) { Action::Auto } else { Action::Text });
            }
            _ => {}
        }
    }
    Some(match action {
        Some(action) => action,
        None => match autocrlf(config)? {
            AutoCrlf::False => Action::Verbatim,
            AutoCrlf::True | AutoCrlf::Input => Action::Auto,
        },
    })
}

#[derive(Default)]
struct Stats {
    crlf: usize,
    lonecr: usize,
    nul: usize,
    printable: usize,
    nonprintable: usize,
}

/// convert.c `gather_stats`.
fn gather_stats(bytes: &[u8]) -> Stats {
    let mut stats = Stats::default();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                stats.crlf += 1;
                i += 1;
            } else {
                stats.lonecr += 1;
            }
        } else if c == b'\n' {
            // A lone line feed: counted by Git, not needed here.
        } else if c == 127 {
            stats.nonprintable += 1;
        } else if c < 32 {
            match c {
                // BS, HT, ESC and FF.
                8 | 9 | 0x1b | 0x0c => stats.printable += 1,
                0 => {
                    stats.nul += 1;
                    stats.nonprintable += 1;
                }
                _ => stats.nonprintable += 1,
            }
        } else {
            stats.printable += 1;
        }
        i += 1;
    }
    // A file that ends with the DOS end-of-file character does not count it as non-printable.
    if bytes.last() == Some(&0x1a) {
        stats.nonprintable = stats.nonprintable.saturating_sub(1);
    }
    stats
}

/// convert.c `convert_is_binary`.
fn is_binary(stats: &Stats) -> bool {
    stats.lonecr > 0 || stats.nul > 0 || (stats.printable >> 7) < stats.nonprintable
}

/// convert.c `crlf_to_git`: `bytes` as Git stores it. `index_has_cr`: the index's blob for the path holds a CR
/// (`has_crlf_in_index`), which stops an `auto` conversion.
pub(super) fn to_git(action: Action, bytes: &[u8], index_has_cr: bool) -> Cow<'_, [u8]> {
    if action == Action::Verbatim || bytes.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let stats = gather_stats(bytes);
    let mut convert = stats.crlf > 0;
    if action == Action::Auto && (is_binary(&stats) || index_has_cr) {
        convert = false;
    }
    if !convert {
        return Cow::Borrowed(bytes);
    }
    let mut converted = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        converted.push(bytes[i]);
        i += 1;
    }
    Cow::Owned(converted)
}

/// convert.c `has_crlf_in_index`: the index's blob for `path` (stage 0, else the "ours" stage of a conflict) contains
/// a CRLF and does not look binary. Some(false) when the path is not in the index or is not a regular file. None when the blob is too large to
/// read within `limit` or cannot be read.
pub(super) fn index_blob_has_cr(index: &IndexFile, repo: &Repository, path: &str, limit: u64) -> Option<bool> {
    let start = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    let mut chosen = None;
    for entry in index.entries[start..].iter().take_while(|entry| entry.path == path) {
        if entry.stage == 0 {
            chosen = Some(entry);
            break;
        }
        if entry.stage == 2 {
            chosen = Some(entry);
        }
    }
    let Some(entry) = chosen else { return Some(false) };
    if entry.mode & 0o170000 != 0o100000 {
        return Some(false);
    }
    let blob = super::blob_within(repo, Oid::from_bytes(&entry.id).ok()?, limit)?;
    let content = blob.content();
    if !content.contains(&b'\r') {
        return Some(false);
    }
    // `has_crlf_in_index`: the blob has CRLF and does not look binary (a CR alone does not count).
    let stats = gather_stats(content);
    Some(stats.crlf > 0 && !is_binary(&stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_becomes_lf_and_lone_carriage_returns_stay() {
        assert_eq!(to_git(Action::Text, b"a\r\nb\rc\r\n", false).as_ref(), b"a\nb\rc\n");
        assert_eq!(to_git(Action::Verbatim, b"a\r\n", false).as_ref(), b"a\r\n");
        assert_eq!(to_git(Action::Text, b"", false).as_ref(), b"");
    }

    #[test]
    fn auto_leaves_binary_looking_content_and_content_the_index_has_a_cr_for() {
        // A lone CR makes `auto` content binary: nothing is converted.
        assert_eq!(to_git(Action::Auto, b"a\r\nb\rc\r\n", false).as_ref(), b"a\r\nb\rc\r\n");
        assert_eq!(to_git(Action::Auto, b"a\0\r\n", false).as_ref(), b"a\0\r\n");
        assert_eq!(to_git(Action::Auto, b"a\r\nb\r\n", true).as_ref(), b"a\r\nb\r\n");
        assert_eq!(to_git(Action::Auto, b"a\r\nb\r\n", false).as_ref(), b"a\nb\n");
    }
}
