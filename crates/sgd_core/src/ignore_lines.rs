//! The lines of a `.gitignore`, `info/exclude`, `core.excludesFile` or `info/sparse-checkout`: which are patterns, and what
//! the last one that matches a path says. `tests/native_patterns.rs` holds every form of line against Git.

use crate::path_rule::{Asked, PathRule};

/// The patterns of a file as they are written, a `!` in front included. A line without anything is none, but one of spaces,
/// or with a CR, is an empty pattern: it matches the empty name of a path that ends with `/`, which only a sparse checkout
/// asks about.
pub(crate) fn pattern_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\n").unwrap_or(line))
        .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
        .map(|line| without_spaces_at_the_end(line.strip_suffix(b"\r").unwrap_or(line)))
}

/// Spaces at the end of a line do not count (tabs do), except for one that a `\` protects.
fn without_spaces_at_the_end(line: &[u8]) -> &[u8] {
    let spaces = line.iter().rev().take_while(|byte| **byte == b' ').count();
    let kept = &line[..line.len() - spaces];
    // (of two `\`, the first protects the second)
    let backslashes = kept.iter().rev().take_while(|byte| **byte == b'\\').count();
    if spaces > 0 && backslashes % 2 == 1 { &line[..kept.len() + 1] } else { kept }
}

#[derive(Debug)]
struct IgnoreRule {
    rule: PathRule,
    /// Without a `!`.
    ignores: bool,
}

/// The patterns of one file.
#[derive(Debug)]
pub(crate) struct IgnoreRules(Vec<IgnoreRule>);

impl IgnoreRules {
    pub(crate) fn read(bytes: &[u8], fold: bool) -> IgnoreRules {
        let rule = |line: &[u8]| {
            let (pattern, ignores) = line.strip_prefix(b"!").map_or((line, true), |rest| (rest, false));
            IgnoreRule { rule: PathRule::new(pattern, fold), ignores }
        };
        IgnoreRules(pattern_lines(bytes).map(rule).collect())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What the last pattern that matches says: `Some(false)` for one with a `!`. None when none matches.
    pub(crate) fn says(&self, asked: &Asked<'_>) -> Option<bool> {
        self.0.iter().rev().find(|rule| rule.rule.matches(asked)).map(|rule| rule.ignores)
    }
}

/// `$GIT_DIR/info/sparse-checkout` when it is not in cone mode: the lines of a `.gitignore`, for the paths to have.
pub(crate) struct PatternLines(IgnoreRules);

impl PatternLines {
    pub(crate) fn new(bytes: &[u8], fold: bool) -> PatternLines {
        PatternLines(IgnoreRules::read(bytes, fold))
    }

    /// Whether `path` (with a `/` at its end for a folder) is part of the checkout. A path no line names goes with the
    /// nearest folder above it that one does.
    pub(crate) fn contains(&self, path: &[u8]) -> bool {
        self.names(path).unwrap_or_else(|| self.folders_above_hold(path))
    }

    /// What a line says about `path` itself, whatever is said about the folders above it.
    pub(crate) fn names(&self, path: &[u8]) -> Option<bool> {
        // (Git asks about `folder/` as about a file without a name in that folder, and only then about the folder)
        self.0.says(&Asked::new(path, false))
    }

    /// The answer for each file of a folder that no line names: that of the nearest folder above it that one does.
    pub(crate) fn folders_above_hold(&self, path: &[u8]) -> bool {
        let slashes = path.iter().enumerate().rev().filter(|(_, byte)| **byte == b'/');
        let mut folders = slashes.map(|(slash, _)| Asked::new(&path[..slash], true));
        folders.find_map(|folder| self.0.says(&folder)).unwrap_or(false)
    }
}
