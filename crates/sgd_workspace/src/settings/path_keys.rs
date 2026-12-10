//! Port of `PathKeys` in `Settings/AppSettings.cs`.
//!
//! Repository path keys: platform separators, no trailing separator, case-insensitive except on Linux.

use std::path::{MAIN_SEPARATOR, Path};

use crate::platform::{OsFamily, OsInfo};

/// C#: `PathKeys`.
pub struct PathKeys;

impl PathKeys {
    /// Paths compare case-sensitively on Linux only (C#: `PathKeys.Comparer`).
    fn case_sensitive() -> bool {
        OsInfo::current() == OsFamily::Linux
    }

    /// `/` becomes the platform separator and one trailing separator goes (not the root's).
    pub fn normalize(path: &str) -> String {
        let replaced: String = path.chars().map(|c| if c == '/' { MAIN_SEPARATOR } else { c }).collect();
        trim_ending_separator(&replaced)
    }

    /// The key two paths are equal by: the text itself on Linux, else its upper-case form (ordinal, ignoring case).
    pub fn fold(key: &str) -> String {
        if Self::case_sensitive() { key.to_string() } else { key.chars().map(simple_upper).collect() }
    }

    /// Equal under the comparer, without normalising.
    pub fn equals(left: &str, right: &str) -> bool {
        if Self::case_sensitive() {
            left == right
        } else {
            left.chars().map(simple_upper).eq(right.chars().map(simple_upper))
        }
    }

    /// Both are set and name the same path after normalising.
    pub fn same(left: Option<&str>, right: Option<&str>) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => Self::equals(&Self::normalize(left), &Self::normalize(right)),
            _ => false,
        }
    }

    /// `text` starts with `prefix` under the comparer (C#: `StartsWith(prefix, PathKeys.Comparison)`).
    pub fn starts_with(text: &str, prefix: &str) -> bool {
        if Self::case_sensitive() {
            text.starts_with(prefix)
        } else {
            let mut text = text.chars().map(simple_upper);
            prefix.chars().map(simple_upper).all(|c| text.next() == Some(c))
        }
    }
}

/// `Path.TrimEndingDirectorySeparator`: one trailing separator, unless the path is a root.
fn trim_ending_separator(path: &str) -> String {
    let ends_with_separator = path.ends_with(MAIN_SEPARATOR) || (cfg!(windows) && path.ends_with('/'));
    if ends_with_separator && Path::new(path).parent().is_some() {
        path[..path.len() - 1].to_string()
    } else {
        path.to_string()
    }
}

/// The invariant upper-case letter, one for one (`OrdinalIgnoreCase` maps characters one to one).
fn simple_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_use_platform_separators_and_no_trailing_separator() {
        let sep = MAIN_SEPARATOR;
        assert_eq!(PathKeys::normalize("a/b/"), format!("a{sep}b"));
        assert_eq!(PathKeys::normalize(&format!("a{sep}b{sep}")), format!("a{sep}b"));
        // Only one separator goes, and a root keeps its own.
        assert_eq!(PathKeys::normalize("a//"), format!("a{sep}"));
        assert_eq!(PathKeys::normalize("/"), sep.to_string());
        if cfg!(windows) {
            assert_eq!(PathKeys::normalize("C:/"), "C:\\");
            assert_eq!(PathKeys::normalize("C:/dev/orchard/.git/"), "C:\\dev\\orchard\\.git");
        }
    }

    #[test]
    fn paths_compare_ignoring_case_except_on_linux() {
        let same = PathKeys::same(Some("/Repo/Orchard/"), Some("/repo/orchard"));
        assert_eq!(same, OsInfo::current() != OsFamily::Linux);
        assert!(PathKeys::same(Some("/a/b/"), Some("/a/b")));
        assert!(!PathKeys::same(None, Some("/a")));
        assert!(!PathKeys::same(None, None));
        assert_eq!(PathKeys::starts_with("/A/B/c", "/a/b/"), OsInfo::current() != OsFamily::Linux);
        assert!(PathKeys::starts_with("/a/b/c", "/a/b/"));
        assert!(!PathKeys::starts_with("/a", "/a/b/"));
    }
}
