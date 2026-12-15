//! Which attributes change the patch of one file, decided per path and per attribute (included from `native_patch.rs`).
//!
//! `git diff` is run with `--no-ext-diff --no-textconv`, so of everything a `.gitattributes` line can say, only a few
//! names reach the text it prints:
//!
//! - `diff`: `-diff` (and the `binary` macro, which libgit2 expands) makes the pair binary, `diff` set makes it text,
//!   `diff=<driver>` names a driver whose `binary` setting does the same and whose function patterns choose the text
//!   after `@@`;
//! - for a side Git reads from the working folder and converts on its way in (`convert_to_git`): `text`, `eol`, `crlf`,
//!   `filter`, `ident` and `working-tree-encoding` (`native_convert` handles those).
//!
//! `export-ignore`, `linguist-*`, `merge`, `whitespace`, `delta` and every other name cannot change a diff and are never
//! looked at: a file they apply to is read like any other. Both sides of a staged or a commit comparison are blobs, so
//! the conversion names do not matter there (`working` is false).
//!
//! libgit2 reads the repository's `.gitattributes` files (working folder, then index), `info/attributes` and the user's
//! and system's files it knows, and expands the `binary` macro. The files the selected Git reads that libgit2 may not
//! (Git for Windows' own `etc/gitattributes`) and `core.attributesFile` (libgit2 reads its path once per handle) are
//! read here with a small matcher: their `diff` setting is used where no repository file says anything, and one that
//! sets a conversion name for a file read from the working folder is declined (and nothing else of theirs is).

use crate::native::SMALL_WORKING_FILE_LIMIT;
use crate::process::Decline;
use git2::{AttrCheckFlags, AttrValue, Repository};
use std::path::{Path, PathBuf};

/// What the attributes say about the text of one file's diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct DiffSetting {
    /// `Some(true)`: Git prints "Binary files differ" whatever the content. `Some(false)`: Git diffs it as text whatever
    /// the content. None: Git looks at the content.
    pub binary: Option<bool>,
    /// A diff driver (built in, or configured with function patterns) that chooses the text after `@@` in a hunk header.
    /// The in-process text has the default one.
    pub function_driver: Option<String>,
}

/// The `diff` names Git has patterns for (userdiff.c).
const BUILT_IN_DRIVERS: [&str; 26] = [
    "ada", "bash", "bibtex", "cpp", "csharp", "css", "dts", "elixir", "fortran", "fountain", "golang", "html", "ini",
    "java", "kotlin", "markdown", "matlab", "objc", "pascal", "perl", "php", "python", "ruby", "rust", "scheme", "tex",
];

/// The names whose value can change what Git prints for a side it reads from the working folder or a blob.
fn relevant_names(working: bool) -> &'static [&'static str] {
    if working { &["diff", "text", "eol", "crlf", "filter", "ident", "working-tree-encoding"] } else { &["diff"] }
}

/// The `diff` setting of `path` (a path relative to the checkout, with `/`).
/// `foreign`: attribute files libgit2 may not read (the selected Git's system file); `core.attributesFile` is read here
/// too, because libgit2 reads its path once per handle.
pub(super) fn diff_setting(
    repo: &Repository,
    config: &git2::Config,
    foreign: &[PathBuf],
    path: &str,
    working: bool,
) -> Result<DiffSetting, Decline> {
    check_attribute_files_are_files(repo, path)?;
    let ignore_case = config.get_bool("core.ignorecase").unwrap_or(cfg!(windows));
    // What the files outside the repository say, the lowest precedence first (a later file wins; a repository file
    // wins over all of them).
    let mut outside = Setting::Unspecified;
    for file in foreign_files(config, foreign) {
        for (name, setting) in file_settings(&file, path, ignore_case)? {
            if name == "diff" {
                outside = setting;
            } else if working && relevant_names(true).contains(&name.as_str()) && setting != Setting::Unspecified {
                return Err(Decline::new(format!(
                    "{} sets {name} for this file, and Simple Git Desktop does not read that file yet",
                    file.display()
                )));
            }
        }
    }
    let flags = AttrCheckFlags::FILE_THEN_INDEX;
    let value = repo
        .get_attr_bytes(Path::new(path), "diff", flags)
        .map_err(|error| Decline::new(format!("the attributes of the file could not be read ({error})")))?;
    let setting = match AttrValue::from_bytes(value) {
        AttrValue::Unspecified => outside,
        AttrValue::True => Setting::Set,
        AttrValue::False => Setting::Unset,
        AttrValue::String(driver) => Setting::Value(driver.to_string()),
        AttrValue::Bytes(_) => return Err(Decline::new("the diff attribute of the file is not text")),
    };
    resolve(config, setting)
}

/// What a `diff` attribute value means for the text of a diff.
fn resolve(config: &git2::Config, setting: Setting) -> Result<DiffSetting, Decline> {
    let mut result = DiffSetting::default();
    match setting {
        Setting::Unspecified => {}
        Setting::Set => result.binary = Some(false),
        Setting::Unset => result.binary = Some(true),
        Setting::Value(driver) => {
            if config.get_entry(&format!("diff.{driver}.binary")).is_ok() {
                match config.get_bool(&format!("diff.{driver}.binary")) {
                    Ok(binary) => result.binary = Some(binary),
                    Err(_) => return Err(Decline::new(format!("diff.{driver}.binary is not a boolean"))),
                }
            }
            let configured =
                ["xfuncname", "funcname"].iter().any(|name| config.get_entry(&format!("diff.{driver}.{name}")).is_ok());
            if configured || BUILT_IN_DRIVERS.contains(&driver.as_str()) {
                result.function_driver = Some(driver);
            }
        }
    }
    Ok(result)
}

/// `core.attributesFile` (when set) after the files the selected Git reads that libgit2 may not.
pub(crate) fn foreign_files(config: &git2::Config, foreign: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = foreign.to_vec();
    if let Ok(path) = config.get_path("core.attributesfile") {
        files.push(path);
    }
    files
}

/// Git ignores an in-tree `.gitattributes` that is a link; libgit2 may follow it. A link anywhere on the file's way up
/// is a file whose rules the two would read differently.
pub(crate) fn check_attribute_files_are_files(repo: &Repository, path: &str) -> Result<(), Decline> {
    let Some(root) = repo.workdir() else { return Ok(()) };
    let mut directory = Path::new(path).parent();
    loop {
        let file = root.join(directory.unwrap_or(Path::new(""))).join(".gitattributes");
        if let Ok(metadata) = std::fs::symlink_metadata(&file)
            && (metadata.file_type().is_symlink() || crate::native::is_reparse_point(&file))
        {
            return Err(Decline::new(format!("{} is a link, which Git does not read", file.display())));
        }
        match directory {
            Some(current) if !current.as_os_str().is_empty() => directory = current.parent(),
            _ => return Ok(()),
        }
    }
}

/// What an attribute value says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Setting {
    /// `name`
    Set,
    /// `-name`
    Unset,
    /// `!name`, or never mentioned
    Unspecified,
    /// `name=value`
    Value(String),
}

/// The relevant settings `file` makes for `path`, in the order of its lines (a later line overrides an earlier one). A
/// file that does not exist makes none.
pub(crate) fn file_settings(file: &Path, path: &str, ignore_case: bool) -> Result<Vec<(String, Setting)>, Decline> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(Decline::transient(format!("{} could not be read ({error})", file.display())));
        }
    };
    if !metadata.is_file() {
        return Ok(Vec::new());
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT {
        return Err(Decline::new(format!("{} is larger than {} KiB", file.display(), SMALL_WORKING_FILE_LIMIT / 1024)));
    }
    let bytes = std::fs::read(file)
        .map_err(|error| Decline::transient(format!("{} could not be read ({error})", file.display())))?;
    Ok(matching_settings(&String::from_utf8_lossy(&bytes), path, ignore_case))
}

/// Settings of the relevant names that the lines of `text` (a file at the top of the checkout) make for `path`.
fn matching_settings(text: &str, path: &str, ignore_case: bool) -> Vec<(String, Setting)> {
    let relevant = relevant_names(true);
    // `[attr]name settings` macros of this file, and the one every Git knows.
    let mut macros: Vec<(String, Vec<String>)> =
        vec![("binary".into(), vec!["-diff".into(), "-merge".into(), "-text".into()])];
    for line in text.lines() {
        if let Some(definition) = line.trim().strip_prefix("[attr]") {
            let mut fields = definition.split_whitespace();
            if let Some(name) = fields.next() {
                macros.push((name.to_string(), fields.map(str::to_string).collect()));
            }
        }
    }
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("[attr]") {
            continue;
        }
        let (pattern, rest) = split_pattern(line);
        if pattern.is_empty() || !pattern_matches(&pattern, path, ignore_case) {
            continue;
        }
        // A macro used as a plain name also sets what it defines (a few levels deep, as Git does).
        let mut pending: Vec<(String, u32)> = rest.split_whitespace().map(|s| (s.to_string(), 0)).collect();
        pending.reverse();
        while let Some((word, depth)) = pending.pop() {
            let (name, setting) = if let Some(name) = word.strip_prefix('-') {
                (name.to_string(), Setting::Unset)
            } else if let Some(name) = word.strip_prefix('!') {
                (name.to_string(), Setting::Unspecified)
            } else if let Some((name, value)) = word.split_once('=') {
                (name.to_string(), Setting::Value(value.to_string()))
            } else {
                (word.clone(), Setting::Set)
            };
            if setting == Setting::Set
                && depth < 8
                && let Some((_, expansion)) = macros.iter().find(|(macro_name, _)| *macro_name == name)
            {
                pending.extend(expansion.iter().rev().map(|s| (s.clone(), depth + 1)));
            }
            if relevant.contains(&name.as_str()) {
                found.push((name, setting));
            }
        }
    }
    found
}

/// A line's pattern (a quoted one is unquoted) and the rest of the line.
fn split_pattern(line: &str) -> (String, &str) {
    if let Some(quoted) = line.strip_prefix('"') {
        let mut pattern = String::new();
        let mut chars = quoted.char_indices();
        while let Some((index, c)) = chars.next() {
            match c {
                '\\' => {
                    if let Some((_, escaped)) = chars.next() {
                        pattern.push(escaped);
                    }
                }
                '"' => return (pattern, &quoted[index + 1..]),
                other => pattern.push(other),
            }
        }
        return (String::new(), "");
    }
    match line.find([' ', '\t']) {
        Some(index) => (line[..index].to_string(), &line[index..]),
        None => (line.to_string(), ""),
    }
}

/// gitattributes pattern matching of a file at the top of the checkout (attr.c `path_matches`): a pattern without a
/// slash matches the file's name; one with a slash (leading or inside) matches the whole path, `*` stopping at slashes.
/// A pattern ending in a slash names a folder and never matches a file.
fn pattern_matches(pattern: &str, path: &str, ignore_case: bool) -> bool {
    if pattern.ends_with('/') {
        return false;
    }
    let (pattern, anchored) = match pattern.strip_prefix('/') {
        Some(rest) => (rest, true),
        None => (pattern, pattern.contains('/')),
    };
    if anchored {
        wildmatch(pattern.as_bytes(), path.as_bytes(), true, ignore_case)
    } else {
        let name = path.rsplit('/').next().unwrap_or(path);
        wildmatch(pattern.as_bytes(), name.as_bytes(), false, ignore_case)
    }
}

/// wildmatch.c (`*`, `?`, `[...]`, `\` and, with `pathname`, `**`).
pub(super) fn wildmatch(pattern: &[u8], text: &[u8], pathname: bool, fold: bool) -> bool {
    let same = |a: u8, b: u8| if fold { a.eq_ignore_ascii_case(&b) } else { a == b };
    let (mut p, mut t) = (0usize, 0usize);
    while p < pattern.len() {
        match pattern[p] {
            b'?' => {
                if t >= text.len() || (pathname && text[t] == b'/') {
                    return false;
                }
                p += 1;
                t += 1;
            }
            b'\\' => {
                p += 1;
                if p >= pattern.len() || t >= text.len() || !same(pattern[p], text[t]) {
                    return false;
                }
                p += 1;
                t += 1;
            }
            b'*' => {
                let mut stars = 0;
                while p < pattern.len() && pattern[p] == b'*' {
                    stars += 1;
                    p += 1;
                }
                let at_component_start = p - stars == 0 || pattern[p - stars - 1] == b'/';
                let double = pathname && stars >= 2 && at_component_start;
                if double && p < pattern.len() && pattern[p] == b'/' {
                    // `**/`: zero or more folders.
                    let rest = &pattern[p + 1..];
                    if wildmatch(rest, &text[t..], pathname, fold) {
                        return true;
                    }
                    let mut at = t;
                    while let Some(slash) = text[at..].iter().position(|c| *c == b'/') {
                        at += slash + 1;
                        if wildmatch(rest, &text[at..], pathname, fold) {
                            return true;
                        }
                    }
                    return false;
                }
                if double && p == pattern.len() {
                    return true;
                }
                let stop_at_slash = pathname;
                if p == pattern.len() {
                    return !stop_at_slash || !text[t..].contains(&b'/');
                }
                let mut at = t;
                loop {
                    if wildmatch(&pattern[p..], &text[at..], pathname, fold) {
                        return true;
                    }
                    if at >= text.len() || (stop_at_slash && text[at] == b'/') {
                        return false;
                    }
                    at += 1;
                }
            }
            b'[' => {
                if t >= text.len() || (pathname && text[t] == b'/') {
                    return false;
                }
                let Some((matched, next)) = bracket(&pattern[p..], text[t], fold) else { return false };
                if !matched {
                    return false;
                }
                p += next;
                t += 1;
            }
            c => {
                if t >= text.len() || !same(c, text[t]) {
                    return false;
                }
                p += 1;
                t += 1;
            }
        }
    }
    t == text.len()
}

/// `[...]` at the start of `pattern`: whether `c` is in the class, and the class's length. None for an unclosed one.
fn bracket(pattern: &[u8], c: u8, fold: bool) -> Option<(bool, usize)> {
    let mut i = 1;
    let negated = matches!(pattern.get(i), Some(b'!') | Some(b'^'));
    if negated {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    let fold_char = |b: u8| if fold { b.to_ascii_lowercase() } else { b };
    let c = fold_char(c);
    loop {
        let current = *pattern.get(i)?;
        if current == b']' && !first {
            return Some((matched != negated, i + 1));
        }
        first = false;
        let low = if current == b'\\' {
            i += 1;
            *pattern.get(i)?
        } else {
            current
        };
        i += 1;
        if pattern.get(i) == Some(&b'-') && pattern.get(i + 1).is_some_and(|next| *next != b']') {
            let mut high = pattern[i + 1];
            i += 2;
            if high == b'\\' {
                high = *pattern.get(i)?;
                i += 1;
            }
            if fold_char(low) <= c && c <= fold_char(high) {
                matched = true;
            }
        } else if fold_char(low) == c {
            matched = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str, path: &str, ignore_case: bool) -> Vec<(String, Setting)> {
        matching_settings(text, path, ignore_case)
    }

    #[test]
    fn names_that_cannot_change_a_diff_are_not_collected() {
        let text = "/tests export-ignore\nvendor/** linguist-vendored\n*.cs text diff=csharp\n*.md merge=union whitespace=fix\n";
        assert_eq!(names(text, "tests/a.rs", false), vec![]);
        assert_eq!(names(text, "vendor/x/y.js", false), vec![]);
        assert_eq!(names(text, "readme.md", false), vec![]);
        assert_eq!(
            names(text, "a/b.cs", false),
            vec![("text".into(), Setting::Set), ("diff".into(), Setting::Value("csharp".into()))]
        );
    }

    #[test]
    fn the_binary_macro_and_user_macros_expand() {
        assert!(names("*.png binary\n", "x/y.png", false).contains(&("diff".into(), Setting::Unset)));
        assert!(
            names("[attr]generated -diff\n*.min.js generated\n", "a.min.js", false)
                .contains(&("diff".into(), Setting::Unset))
        );
        assert_eq!(names("*.png binary\n", "x/y.jpg", false), vec![]);
    }

    #[test]
    fn patterns_match_as_gitattributes_say() {
        assert!(pattern_matches("*.rs", "a/b/c.rs", false));
        assert!(pattern_matches("/top.txt", "top.txt", false));
        assert!(!pattern_matches("/top.txt", "a/top.txt", false));
        assert!(pattern_matches("docs/*.md", "docs/a.md", false));
        assert!(!pattern_matches("docs/*.md", "docs/sub/a.md", false));
        assert!(pattern_matches("docs/**", "docs/sub/a.md", false));
        assert!(pattern_matches("**/a.md", "x/y/a.md", false));
        assert!(pattern_matches("**/a.md", "a.md", false));
        assert!(!pattern_matches("tests/", "tests", false));
        assert!(pattern_matches("*.PNG", "pic.png", true));
        assert!(!pattern_matches("*.PNG", "pic.png", false));
        assert!(pattern_matches("[a-c]?.txt", "bz.txt", false));
        assert!(!pattern_matches("[!a-c]?.txt", "bz.txt", false));
    }
}
