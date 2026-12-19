//! Git's attributes, read the way Git reads them (attr.c), for the in-process routes (included from `native_patch.rs`).
//!
//! One matcher answers for every file, so a repository's `.gitattributes` and a user's attributes file are read by the
//! same code. libgit2's lookup is not used: it does not parse quoted patterns, it applies lines Git ignores (a leading
//! `!`, an invalid attribute name such as a trailing `# note`), it reads `<xdg>/git/attributes` even when
//! `core.attributesFile` is set, and it forgets whether a line said `!name` ("unspecified on purpose") or nothing.
//!
//! What is reproduced (attr.c, dir.c `match_pathname`/`match_basename`, wildmatch.c):
//!
//! - The order of the files, lowest precedence first: the built-in `binary` macro, the system file, `core.attributesFile`
//!   or else `<xdg>/git/attributes`, the `.gitattributes` files from the top of the checkout down to the file's folder,
//!   `$GIT_DIR/info/attributes` (in the common folder of a linked worktree). A later line beats an earlier one, a file
//!   nearer the file beats one farther away, `-name`, `!name`, `name` and `name=value` each settle a name, and a name
//!   that is settled is not changed by a file of lower precedence.
//! - `[attr]` macros, accepted in the system, global, top-level and info files only (a macro line in a nested file is
//!   ignored), expanded only when the macro's own name is set (`binary`, `name` but not `-name` or `name=x`), and never
//!   overriding a name a line of higher precedence settled.
//! - Quoted patterns with C escapes, a leading `/`, `**`, brackets, trailing and escaped blanks, patterns that end in a
//!   slash (they name folders, and a file never matches them), `core.ignorecase`.
//! - Lines Git ignores: comments, lines of 2,048 bytes or more, a negative (`!`) pattern, a line with an invalid
//!   attribute name (all of its words are dropped), a UTF-8 byte order mark at the top of a file.
//!
//! What Git reads from where depends on the command: a top-level or nested `.gitattributes` is read from the working
//! folder, and from the index when it is missing there. `git diff` of two trees (and `diff-tree`, in some versions)
//! does not load the index, so for those comparisons a file that exists only in the index is a case this module
//! declines. Links (a `.gitattributes` that is a link) and files above the small-file limit are declined too, and so is
//! everything that moves the sources (`attr.tree`, a relative or `~user` path in `core.attributesFile`).
//!
//! `git diff` is run with `--no-ext-diff --no-textconv`, so of everything a `.gitattributes` line can say, only a few
//! names reach the text it prints: `diff` (`-diff` and the `binary` macro make the pair binary, `diff` set makes it text,
//! `diff=<driver>` names a driver whose `binary` setting does the same and whose function patterns choose the text after
//! `@@`), and, for a side Git reads from the working folder, the conversion names `native_convert` handles. Git applies
//! `diff` only to regular files: a link or a submodule gets none.

use crate::native::SMALL_WORKING_FILE_LIMIT;
use crate::process::Decline;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

// ---------------------------------------------------------------------------------------------------------------
// Where the files are, and what reads the index

/// What Git does when a `.gitattributes` is missing from the working folder but the index has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexFallback {
    /// The command loads the index and reads the index's copy (`git diff`, `git diff --cached`, `git check-attr`).
    Use,
    /// The command may or may not load the index (`git diff A B`, `diff-tree`, `diff --no-index`, by version): a file
    /// that exists only in the index is declined.
    DeclineWhenNeeded,
}

/// Which copy of a `.gitattributes` Git reads first (attr.c `read_attr`, by the direction of the command).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ReadOrder {
    /// `GIT_ATTR_CHECKIN`: the working file, and the index's copy when there is none. What `git add`, `git commit`
    /// and `git diff` do.
    #[default]
    FileThenIndex,
    /// `GIT_ATTR_CHECKOUT`: the index's copy, and the working file when the index has none. What `git checkout` and
    /// `git switch` do while they write files; the index is then the one the command is building (the target's).
    IndexThenFile,
}

/// What the index holds for one path, as far as an attribute file is concerned.
pub(crate) enum IndexBlob {
    /// The index has no such entry (the working file is then read, in either order).
    Absent,
    /// The index will not have it and neither will the working folder (a checkout removes it before it writes):
    /// nothing is read. Only a caller that knows the result of a move returns this.
    Removed,
    Regular(Vec<u8>),
    /// An entry that is not a regular file (a link, a submodule): Git's reading of it is not reproduced.
    Other,
}

/// The index's copy of a file (stage 0, else the "ours" stage of a conflict).
pub(crate) trait IndexBlobs {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline>;
}

/// An index with no files (a repository that never staged anything, and tests).
#[allow(dead_code)] // the tests and the status read of another lane
pub(crate) struct NoIndex;

impl IndexBlobs for NoIndex {
    fn attribute_blob(&self, _path: &str) -> Result<IndexBlob, Decline> {
        Ok(IndexBlob::Absent)
    }
}

/// The index of a libgit2 handle (for a caller that has only the handle; see `Attributes::for_repository`).
#[allow(dead_code)]
pub(crate) struct Git2Index<'a>(pub &'a git2::Repository);

impl IndexBlobs for Git2Index<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        let index = self.0.index().map_err(|error| Decline::new(format!("the index could not be read ({error})")))?;
        let entry = index.get_path(Path::new(path), 0).or_else(|| index.get_path(Path::new(path), 2));
        let Some(entry) = entry else { return Ok(IndexBlob::Absent) };
        if entry.mode & 0o170000 != 0o100000 {
            return Ok(IndexBlob::Other);
        }
        let blob = super::blob_within(self.0, entry.id, SMALL_WORKING_FILE_LIMIT)
            .ok_or_else(|| Decline::new(format!("the index's {path} could not be read or is large")))?;
        Ok(IndexBlob::Regular(blob.content().to_vec()))
    }
}

/// The files attributes come from.
pub(crate) struct Sources {
    /// The selected Git's system file.
    pub system: Option<PathBuf>,
    /// `core.attributesFile`, or else `<xdg>/git/attributes`.
    pub global: Option<PathBuf>,
    /// `<common folder>/info/attributes`.
    pub info: Option<PathBuf>,
    /// The folder the `.gitattributes` files are read from.
    pub worktree: PathBuf,
    pub ignore_case: bool,
    pub fallback: IndexFallback,
    pub order: ReadOrder,
}

impl Sources {
    /// `xdg`: `<xdg>/git/attributes`, which Git reads only when `core.attributesFile` is not set.
    pub fn new(
        config: &git2::Config,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
        info: Option<PathBuf>,
        worktree: PathBuf,
        fallback: IndexFallback,
    ) -> Result<Sources, Decline> {
        if config.get_entry("attr.tree").is_ok() {
            return Err(Decline::new("attr.tree names another source of attributes, which is not read"));
        }
        let ignore_case = config.get_bool("core.ignorecase").unwrap_or(cfg!(windows));
        let global = global_file(config, xdg)?;
        Ok(Sources { system, global, info, worktree, ignore_case, fallback, order: ReadOrder::FileThenIndex })
    }

    /// The same sources, read in another order (see [`ReadOrder`]).
    pub fn with_order(mut self, order: ReadOrder) -> Sources {
        self.order = order;
        self
    }
}

/// The user's attributes file: `core.attributesFile` when it is set (the XDG file is then not read), else the XDG file.
pub(crate) fn global_file(config: &git2::Config, xdg: Option<PathBuf>) -> Result<Option<PathBuf>, Decline> {
    named_file(config, "core.attributesFile", xdg)
}

/// A file a path-valued key names (`core.attributesFile`, `core.excludesFile`), or `xdg` when the key is not set.
pub(crate) fn named_file(config: &git2::Config, key: &str, xdg: Option<PathBuf>) -> Result<Option<PathBuf>, Decline> {
    let Ok(entry) = config.get_entry(key) else { return Ok(xdg) };
    if !entry.has_value() {
        return Err(Decline::new(format!("{key} has no value")));
    }
    let value =
        std::str::from_utf8(entry.value_bytes()).map_err(|_| Decline::new(format!("{key} is not text")))?.to_string();
    if value.is_empty() {
        return Ok(None);
    }
    let path = if let Some(rest) = value.strip_prefix("~/") {
        home_directory()
            .ok_or_else(|| Decline::new(format!("{key} starts with ~, and the home folder is not known")))?
            .join(rest)
    } else if value.starts_with('~') || value.starts_with("%(prefix)/") {
        return Err(Decline::new(format!("{key} has a form of path that is not read")));
    } else {
        PathBuf::from(&value)
    };
    if !path.is_absolute() {
        return Err(Decline::new(format!("{key} is a relative path, which Git resolves from its own folder")));
    }
    Ok(Some(path))
}

/// `$HOME`, else Git for Windows' fallbacks.
fn home_directory() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(home) = var("HOME") {
        return Some(PathBuf::from(home));
    }
    if cfg!(windows) {
        if let (Some(drive), Some(path)) = (var("HOMEDRIVE"), var("HOMEPATH")) {
            let mut home = drive;
            home.push(path);
            return Some(PathBuf::from(home));
        }
        return var("USERPROFILE").map(PathBuf::from);
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------
// Parsing (attr.c `parse_attr_line`)

const MAX_LINE_LENGTH: usize = 2048;

fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// `[-A-Za-z0-9_.]+`, not starting with `-`.
fn attr_name_valid(name: &[u8]) -> bool {
    !name.is_empty()
        && name[0] != b'-'
        && name.iter().all(|c| *c == b'-' || *c == b'.' || *c == b'_' || c.is_ascii_alphanumeric())
}

fn is_glob_special(byte: u8) -> bool {
    matches!(byte, b'*' | b'?' | b'[' | b'\\')
}

fn simple_length(text: &[u8]) -> usize {
    text.iter().position(|c| is_glob_special(*c)).unwrap_or(text.len())
}

#[derive(Debug, Clone)]
pub(crate) struct Pattern {
    /// Without a leading `!` and a trailing `/`.
    pub(crate) text: Vec<u8>,
    pub(crate) no_dir: bool,
    pub(crate) must_be_dir: bool,
    pub(crate) no_wildcard_len: usize,
    pub(crate) ends_with: bool,
}

impl Pattern {
    /// The pattern of one line of a pattern file, without a leading `!` (dir.c `parse_path_pattern`); `native_ignore`
    /// reads `.gitignore` files with the same matcher.
    pub(crate) fn from_line(full: &[u8]) -> Pattern {
        let must_be_dir = full.last() == Some(&b'/');
        let text = if must_be_dir { &full[..full.len() - 1] } else { full };
        let no_dir = !text.contains(&b'/');
        let no_wildcard_len = simple_length(full).min(text.len());
        let ends_with = full.first() == Some(&b'*') && simple_length(&full[1..]) == full.len() - 1;
        Pattern { text: text.to_vec(), no_dir, must_be_dir, no_wildcard_len, ends_with }
    }
}

#[derive(Debug, Clone)]
enum RuleKind {
    Pattern(Pattern),
    Macro(String),
}

#[derive(Debug, Clone)]
struct Rule {
    kind: RuleKind,
    /// In the order of the line; `Setting::Unspecified` is `!name`.
    states: Vec<(String, Setting)>,
}

/// quote.c `unquote_c_style` of a string that starts with a quote: the text and what follows the closing quote. None
/// for a string Git cannot unquote (it is then read as an unquoted word).
fn unquote(quoted: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut out = Vec::new();
    let mut i = 1;
    loop {
        match *quoted.get(i)? {
            b'"' => return Some((out, &quoted[i + 1..])),
            b'\\' => {
                i += 1;
                let escaped = *quoted.get(i)?;
                let byte = match escaped {
                    b'a' => 7,
                    b'b' => 8,
                    b'f' => 12,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'v' => 11,
                    b'\\' | b'"' => escaped,
                    b'0'..=b'3' => {
                        let second = *quoted.get(i + 1)?;
                        let third = *quoted.get(i + 2)?;
                        if !(b'0'..=b'7').contains(&second) || !(b'0'..=b'7').contains(&third) {
                            return None;
                        }
                        i += 2;
                        ((escaped - b'0') << 6) | ((second - b'0') << 3) | (third - b'0')
                    }
                    _ => return None,
                };
                out.push(byte);
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
}

/// The words after the pattern: None when one of them is not a valid attribute (Git then drops the whole line).
fn parse_states(mut rest: &[u8]) -> Option<Vec<(String, Setting)>> {
    let mut states = Vec::new();
    while !rest.is_empty() {
        let end = rest.iter().position(|c| is_blank(*c)).unwrap_or(rest.len());
        // `strchr(cp, '=')` looks at the whole rest of the line; an `=` after this word is not this word's.
        let equals = rest.iter().position(|c| *c == b'=').filter(|at| *at < end);
        let name_end = equals.unwrap_or(end);
        let (prefix, start) = match rest[0] {
            b'-' => (Some(Setting::Unset), 1),
            b'!' => (Some(Setting::Unspecified), 1),
            _ => (None, 0),
        };
        if name_end < start {
            return None;
        }
        let name = &rest[start..name_end];
        if !attr_name_valid(name) || name.starts_with(b"builtin_") {
            return None;
        }
        let setting = match (prefix, equals) {
            (Some(setting), _) => setting,
            (None, None) => Setting::Set,
            (None, Some(at)) => Setting::Value(String::from_utf8_lossy(&rest[at + 1..end]).into_owned()),
        };
        states.push((String::from_utf8_lossy(name).into_owned(), setting));
        let after = &rest[end..];
        let blanks = after.iter().position(|c| !is_blank(*c)).unwrap_or(after.len());
        rest = &after[blanks..];
    }
    Some(states)
}

fn parse_line(line: &[u8], macro_ok: bool) -> Option<Rule> {
    let start = line.iter().position(|c| !is_blank(*c))?;
    if line[start] == b'#' {
        return None;
    }
    if line.len() >= MAX_LINE_LENGTH {
        return None;
    }
    let word = &line[start..];
    let plain = || {
        let end = word.iter().position(|c| is_blank(*c)).unwrap_or(word.len());
        (word[..end].to_vec(), &word[end..])
    };
    let (name, rest) = if word[0] == b'"' { unquote(word).unwrap_or_else(plain) } else { plain() };
    let skip = rest.iter().position(|c| !is_blank(*c)).unwrap_or(rest.len());
    let rest = &rest[skip..];
    if name.len() > b"[attr]".len() && name.starts_with(b"[attr]") {
        if !macro_ok {
            return None;
        }
        let after = &name[b"[attr]".len()..];
        let after = &after[after.iter().position(|c| !is_blank(*c)).unwrap_or(after.len())..];
        let end = after.iter().position(|c| is_blank(*c)).unwrap_or(after.len());
        if !attr_name_valid(&after[..end]) {
            return None;
        }
        let states = parse_states(rest)?;
        return Some(Rule { kind: RuleKind::Macro(String::from_utf8_lossy(&after[..end]).into_owned()), states });
    }
    let states = parse_states(rest)?;
    let mut text = name.as_slice();
    if text.first() == Some(&b'!') {
        return None;
    }
    let must_be_dir = text.last() == Some(&b'/');
    let full = text;
    if must_be_dir {
        text = &text[..text.len() - 1];
    }
    let no_dir = !text.contains(&b'/');
    let no_wildcard_len = simple_length(full).min(text.len());
    let ends_with = full.first() == Some(&b'*') && simple_length(&full[1..]) == full.len() - 1;
    Some(Rule {
        kind: RuleKind::Pattern(Pattern { text: text.to_vec(), no_dir, must_be_dir, no_wildcard_len, ends_with }),
        states,
    })
}

fn parse_file(bytes: &[u8], macro_ok: bool, source: &Path) -> Result<Vec<Rule>, Decline> {
    if bytes.contains(&0) {
        return Err(Decline::new(format!("{} has a NUL byte", source.display())));
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    Ok(bytes.split(|c| *c == b'\n').filter_map(|line| parse_line(line, macro_ok)).collect())
}

// ---------------------------------------------------------------------------------------------------------------
// Matching (dir.c, wildmatch.c)

fn equal(a: &[u8], b: &[u8], fold: bool) -> bool {
    if fold { a.eq_ignore_ascii_case(b) } else { a == b }
}

pub(crate) fn match_basename(basename: &[u8], pattern: &Pattern, fold: bool) -> bool {
    let text = pattern.text.as_slice();
    if pattern.no_wildcard_len == text.len() {
        return text.len() == basename.len() && equal(text, basename, fold);
    }
    if pattern.ends_with {
        let tail = text.len() - 1;
        return tail <= basename.len() && equal(&text[1..], &basename[basename.len() - tail..], fold);
    }
    wildmatch(text, basename, false, fold)
}

pub(crate) fn match_pathname(path: &[u8], base: &[u8], pattern: &Pattern, fold: bool) -> bool {
    let (mut text, mut prefix) = (pattern.text.as_slice(), pattern.no_wildcard_len);
    if text.first() == Some(&b'/') {
        text = &text[1..];
        prefix = prefix.saturating_sub(1);
    }
    let base_length = base.len();
    if path.len() < base_length + 1
        || (base_length > 0 && path[base_length] != b'/')
        || !equal(&path[..base_length], base, fold)
    {
        return false;
    }
    let name_length = if base_length > 0 { path.len() - base_length - 1 } else { path.len() };
    let mut name = &path[path.len() - name_length..];
    if prefix > 0 {
        if prefix > name.len() || !equal(&text[..prefix], &name[..prefix], fold) {
            return false;
        }
        text = &text[prefix..];
        name = &name[prefix..];
        if text.is_empty() && name.is_empty() {
            return true;
        }
    }
    wildmatch(text, name, true, fold)
}

/// attr.c `path_matches` for a path that names a file.
fn rule_matches(pattern: &Pattern, path: &[u8], base: &[u8], fold: bool) -> bool {
    if pattern.must_be_dir {
        return false;
    }
    if pattern.no_dir {
        let offset = path.iter().rposition(|c| *c == b'/').map_or(0, |at| at + 1);
        return match_basename(&path[offset..], pattern, fold);
    }
    match_pathname(path, base, pattern, fold)
}

const WM_MATCH: i32 = 0;
const WM_NOMATCH: i32 = 1;
const WM_ABORT_ALL: i32 = -1;
const WM_ABORT_TO_STARSTAR: i32 = -2;

/// wildmatch.c: `*`, `?`, `[...]` (with `[:class:]`), `\` and, with `pathname`, `**` and slashes that only a slash
/// matches.
pub(crate) fn wildmatch(pattern: &[u8], text: &[u8], pathname: bool, fold: bool) -> bool {
    dowild(pattern, 0, text, 0, pathname, fold) == WM_MATCH
}

fn class_matches(name: &[u8], t: u8, fold: bool) -> Option<bool> {
    Some(match name {
        b"alnum" => t.is_ascii_alphanumeric(),
        b"alpha" => t.is_ascii_alphabetic(),
        b"blank" => t == b' ' || t == b'\t',
        b"cntrl" => t.is_ascii_control(),
        b"digit" => t.is_ascii_digit(),
        b"graph" => (33..=126).contains(&t),
        b"lower" => t.is_ascii_lowercase(),
        b"print" => (32..=126).contains(&t),
        b"punct" => t.is_ascii_punctuation(),
        b"space" => matches!(t, b' ' | b'\t' | b'\n' | b'\r'),
        b"upper" => t.is_ascii_uppercase() || (fold && t.is_ascii_lowercase()),
        b"xdigit" => t.is_ascii_hexdigit(),
        _ => return None,
    })
}

fn dowild(pat: &[u8], mut p: usize, text: &[u8], mut t: usize, pathname: bool, fold: bool) -> i32 {
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);
    let origin = p;
    loop {
        let mut p_ch = at(pat, p);
        if p_ch == 0 {
            break;
        }
        let mut t_ch = at(text, t);
        if t_ch == 0 && p_ch != b'*' {
            return WM_ABORT_ALL;
        }
        if fold && t_ch.is_ascii_uppercase() {
            t_ch = t_ch.to_ascii_lowercase();
        }
        if fold && p_ch.is_ascii_uppercase() {
            p_ch = p_ch.to_ascii_lowercase();
        }
        match p_ch {
            b'\\' => {
                p += 1;
                p_ch = at(pat, p);
                if t_ch != p_ch {
                    return WM_NOMATCH;
                }
            }
            b'?' => {
                if pathname && t_ch == b'/' {
                    return WM_NOMATCH;
                }
            }
            b'*' => {
                p += 1;
                let match_slash;
                if at(pat, p) == b'*' {
                    let before = p as isize - 2;
                    p += 1;
                    while at(pat, p) == b'*' {
                        p += 1;
                    }
                    let at_start = before < origin as isize || at(pat, before as usize) == b'/';
                    let next = at(pat, p);
                    if at_start && (next == 0 || next == b'/' || (next == b'\\' && at(pat, p + 1) == b'/')) {
                        // `foo/**/bar` matches `foo/bar`: try the rest with nothing taken by `**/`.
                        if next == b'/' && dowild(pat, p + 1, text, t, pathname, fold) == WM_MATCH {
                            return WM_MATCH;
                        }
                        match_slash = true;
                    } else {
                        match_slash = false;
                    }
                } else {
                    match_slash = !pathname;
                }
                if at(pat, p) == 0 {
                    if !match_slash && text.get(t..).is_some_and(|rest| rest.contains(&b'/')) {
                        return WM_NOMATCH;
                    }
                    return WM_MATCH;
                } else if !match_slash && at(pat, p) == b'/' {
                    // One `*` followed by a slash matches up to the next slash; the loop below consumes the slash.
                    let Some(slash) = text.get(t..).and_then(|rest| rest.iter().position(|c| *c == b'/')) else {
                        return WM_NOMATCH;
                    };
                    t += slash;
                } else {
                    loop {
                        if t_ch == 0 {
                            break;
                        }
                        // Skip ahead to a literal that follows the star.
                        if !is_glob_special(at(pat, p)) {
                            let mut literal = at(pat, p);
                            if fold && literal.is_ascii_uppercase() {
                                literal = literal.to_ascii_lowercase();
                            }
                            loop {
                                t_ch = at(text, t);
                                if t_ch == 0 || !(match_slash || t_ch != b'/') {
                                    break;
                                }
                                if fold && t_ch.is_ascii_uppercase() {
                                    t_ch = t_ch.to_ascii_lowercase();
                                }
                                if t_ch == literal {
                                    break;
                                }
                                t += 1;
                            }
                            if t_ch != literal {
                                return WM_NOMATCH;
                            }
                        }
                        let matched = dowild(pat, p, text, t, pathname, fold);
                        if matched != WM_NOMATCH {
                            if !match_slash || matched != WM_ABORT_TO_STARSTAR {
                                return matched;
                            }
                        } else if !match_slash && t_ch == b'/' {
                            return WM_ABORT_TO_STARSTAR;
                        }
                        t += 1;
                        t_ch = at(text, t);
                    }
                    return WM_ABORT_ALL;
                }
            }
            b'[' => {
                p += 1;
                p_ch = at(pat, p);
                if p_ch == b'^' {
                    p_ch = b'!';
                }
                let negated = p_ch == b'!';
                if negated {
                    p += 1;
                    p_ch = at(pat, p);
                }
                let mut prev_ch = 0u8;
                let mut matched = false;
                loop {
                    if p_ch == 0 {
                        return WM_ABORT_ALL;
                    }
                    if p_ch == b'\\' {
                        p += 1;
                        p_ch = at(pat, p);
                        if p_ch == 0 {
                            return WM_ABORT_ALL;
                        }
                        if t_ch == p_ch {
                            matched = true;
                        }
                    } else if p_ch == b'-' && prev_ch != 0 && at(pat, p + 1) != 0 && at(pat, p + 1) != b']' {
                        p += 1;
                        p_ch = at(pat, p);
                        if p_ch == b'\\' {
                            p += 1;
                            p_ch = at(pat, p);
                            if p_ch == 0 {
                                return WM_ABORT_ALL;
                            }
                        }
                        if t_ch <= p_ch && t_ch >= prev_ch {
                            matched = true;
                        } else if fold && t_ch.is_ascii_lowercase() {
                            let upper = t_ch.to_ascii_uppercase();
                            if upper <= p_ch && upper >= prev_ch {
                                matched = true;
                            }
                        }
                        p_ch = 0;
                    } else if p_ch == b'[' && at(pat, p + 1) == b':' {
                        let start = p + 2;
                        p = start;
                        loop {
                            p_ch = at(pat, p);
                            if p_ch == 0 || p_ch == b']' {
                                break;
                            }
                            p += 1;
                        }
                        if p_ch == 0 {
                            return WM_ABORT_ALL;
                        }
                        let length = p as isize - start as isize - 1;
                        if length < 0 || at(pat, p - 1) != b':' {
                            // No `:]`: an ordinary `[`.
                            p = start - 2;
                            p_ch = b'[';
                            if t_ch == p_ch {
                                matched = true;
                            }
                        } else {
                            match class_matches(&pat[start..start + length as usize], t_ch, fold) {
                                Some(true) => matched = true,
                                Some(false) => {}
                                None => return WM_ABORT_ALL,
                            }
                            p_ch = 0;
                        }
                    } else if t_ch == p_ch {
                        matched = true;
                    }
                    prev_ch = p_ch;
                    p += 1;
                    p_ch = at(pat, p);
                    if p_ch == b']' {
                        break;
                    }
                }
                if matched == negated || (pathname && t_ch == b'/') {
                    return WM_NOMATCH;
                }
            }
            _ => {
                if t_ch != p_ch {
                    return WM_NOMATCH;
                }
            }
        }
        t += 1;
        p += 1;
    }
    if t < text.len() { WM_NOMATCH } else { WM_MATCH }
}

// ---------------------------------------------------------------------------------------------------------------
// The stack of files for one path (attr.c `collect_some_attrs`)

/// One file of the stack: its rules and the folder its patterns are relative to ("" for the top and for the files outside
/// the checkout).
struct Frame {
    base: String,
    rules: Arc<Vec<Rule>>,
}

/// The settings of one path: every name some line settled (an explicit `!name` included).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    values: HashMap<String, Setting>,
}

impl Resolved {
    /// The setting of `name`; unspecified when no line settled it or one said `!name`.
    pub fn get(&self, name: &str) -> Setting {
        self.values.get(name).cloned().unwrap_or(Setting::Unspecified)
    }

    /// The same settings with nothing said about `name` (a `filter` the configuration has no command for, which Git
    /// does not run).
    pub fn without(&self, name: &str) -> Resolved {
        let mut values = self.values.clone();
        values.remove(name);
        Resolved { values }
    }

    /// Whether a line settled `name` (`!name` included).
    #[allow(dead_code)] // the tests
    pub fn mentions(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// `git check-attr -a`: every name that is set, unset or has a value, sorted by name.
    #[allow(dead_code)] // the tests
    pub fn all(&self) -> Vec<(String, Setting)> {
        let mut all: Vec<(String, Setting)> = self
            .values
            .iter()
            .filter(|(_, value)| **value != Setting::Unspecified)
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

/// The built-in `[attr]binary -diff -merge -text`.
fn builtin_rules() -> Arc<Vec<Rule>> {
    Arc::new(vec![Rule {
        kind: RuleKind::Macro("binary".into()),
        states: vec![
            ("diff".into(), Setting::Unset),
            ("merge".into(), Setting::Unset),
            ("text".into(), Setting::Unset),
        ],
    }])
}

fn fill_one(
    states: &[(String, Setting)],
    macros: &HashMap<String, &Rule>,
    values: &mut HashMap<String, Setting>,
    depth: usize,
) {
    for (name, setting) in states.iter().rev() {
        if values.contains_key(name) {
            continue;
        }
        values.insert(name.clone(), setting.clone());
        if *setting == Setting::Set
            && depth < 64
            && let Some(rule) = macros.get(name)
        {
            fill_one(&rule.states, macros, values, depth + 1);
        }
    }
}

/// The settings of `path` (a file, relative, with `/`) from `frames`, the highest precedence first.
fn evaluate(frames: &[Frame], path: &str, ignore_case: bool) -> Resolved {
    let mut macros: HashMap<String, &Rule> = HashMap::new();
    for frame in frames {
        for rule in frame.rules.iter().rev() {
            if let RuleKind::Macro(name) = &rule.kind {
                macros.entry(name.clone()).or_insert(rule);
            }
        }
    }
    let mut values = HashMap::new();
    for frame in frames {
        for rule in frame.rules.iter().rev() {
            if let RuleKind::Pattern(pattern) = &rule.kind
                && rule_matches(pattern, path.as_bytes(), frame.base.as_bytes(), ignore_case)
            {
                fill_one(&rule.states, &macros, &mut values, 0);
            }
        }
    }
    Resolved { values }
}

/// A reader of attributes for one checkout, with the parsed files kept for the next path.
pub(crate) struct Attributes {
    sources: Sources,
    cache: Mutex<HashMap<String, Arc<Vec<Rule>>>>,
    /// `.gitattributes` files whose working copy is not there to be read: `git checkout` unlinks a file before it
    /// asks for the attributes of it, so the index decides (see [`Attributes::with_unlinked`]).
    unlinked: Vec<String>,
}

impl Attributes {
    pub fn new(sources: Sources) -> Attributes {
        Attributes { sources, cache: Mutex::new(HashMap::new()), unlinked: Vec::new() }
    }

    /// The same reader where the working copy of each of these `.gitattributes` files (paths relative to the checkout)
    /// is treated as absent, whatever is on the disk: the index's copy (stage 0, else the "ours" stage) is read, and
    /// when the index has none the file has no rules. Every other file is read in the order of the sources.
    pub fn with_unlinked(mut self, paths: Vec<String>) -> Attributes {
        self.unlinked = paths;
        self
    }

    /// The attributes of a libgit2 handle's checkout, for a caller that has only the handle: the working folder, the
    /// index of the handle (use [`Git2Index`]) and `info/attributes` of its common folder. `system` and `xdg` are the
    /// selected Git's files.
    #[allow(dead_code)]
    pub fn for_repository(
        repo: &git2::Repository,
        config: &git2::Config,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
    ) -> Result<Attributes, Decline> {
        let worktree = repo.workdir().ok_or_else(|| Decline::new("the repository has no working folder"))?;
        let info = Some(repo.commondir().join("info").join("attributes"));
        Ok(Attributes::new(Sources::new(config, system, xdg, info, worktree.to_path_buf(), IndexFallback::Use)?))
    }

    #[allow(dead_code)]
    pub fn ignore_case(&self) -> bool {
        self.sources.ignore_case
    }

    fn cached(
        &self,
        key: &str,
        source: &Path,
        load: impl FnOnce() -> Result<Option<(Vec<u8>, bool)>, Decline>,
    ) -> Result<Arc<Vec<Rule>>, Decline> {
        if let Some(rules) = self.cache.lock().expect("the attribute cache is not poisoned").get(key) {
            return Ok(rules.clone());
        }
        let rules = match load()? {
            Some((bytes, macro_ok)) => Arc::new(parse_file(&bytes, macro_ok, source)?),
            None => Arc::new(Vec::new()),
        };
        self.cache.lock().expect("the attribute cache is not poisoned").insert(key.to_string(), rules.clone());
        Ok(rules)
    }

    fn outside_file(&self, key: &str, file: &Option<PathBuf>) -> Result<Option<Arc<Vec<Rule>>>, Decline> {
        let Some(file) = file else { return Ok(None) };
        let rules = self.cached(key, file, || Ok(read_plain(file)?.map(|bytes| (bytes, true))))?;
        Ok(Some(rules))
    }

    fn directory_file(&self, directory: &str, index: &dyn IndexBlobs) -> Result<Arc<Vec<Rule>>, Decline> {
        let relative =
            if directory.is_empty() { ".gitattributes".to_string() } else { format!("{directory}/.gitattributes") };
        let file = self.sources.worktree.join(&relative);
        self.cached(&format!("dir:{directory}"), &file, || {
            if self.sources.order == ReadOrder::IndexThenFile || self.unlinked.contains(&relative) {
                let from_disk = self.sources.order == ReadOrder::IndexThenFile && !self.unlinked.contains(&relative);
                return match index.attribute_blob(&relative)? {
                    IndexBlob::Regular(bytes) => Ok(Some((bytes, directory.is_empty()))),
                    IndexBlob::Removed => Ok(None),
                    IndexBlob::Other => Err(Decline::new(format!(
                        "{relative} is a link or a submodule in the index, which is not read"
                    ))),
                    IndexBlob::Absent if from_disk => {
                        Ok(read_checked(&file)?.map(|bytes| (bytes, directory.is_empty())))
                    }
                    IndexBlob::Absent => Ok(None),
                };
            }
            if let Some(bytes) = read_checked(&file)? {
                return Ok(Some((bytes, directory.is_empty())));
            }
            match index.attribute_blob(&relative)? {
                IndexBlob::Absent | IndexBlob::Removed => Ok(None),
                IndexBlob::Other => {
                    Err(Decline::new(format!("{relative} is a link or a submodule in the index, which is not read")))
                }
                IndexBlob::Regular(bytes) => match self.sources.fallback {
                    IndexFallback::Use => Ok(Some((bytes, directory.is_empty()))),
                    IndexFallback::DeclineWhenNeeded => Err(Decline::new(format!(
                        "{relative} exists only in the index, which Git reads for some comparisons and not for others"
                    ))),
                },
            }
        })
    }

    /// The settings of `path` (relative to the checkout, with `/`, naming a file).
    pub fn resolve(&self, path: &str, index: &dyn IndexBlobs) -> Result<Resolved, Decline> {
        if path.is_empty()
            || path.starts_with('/')
            || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(Decline::new("the path is not a plain path inside the checkout"));
        }
        let mut frames: Vec<Frame> = Vec::new();
        if let Some(rules) = self.outside_file("info", &self.sources.info)? {
            frames.push(Frame { base: String::new(), rules });
        }
        let mut directories = vec![String::new()];
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash;
            directories.push(path[..at].to_string());
            at += 1;
        }
        for directory in directories.iter().rev() {
            let rules = self.directory_file(directory, index)?;
            frames.push(Frame { base: directory.clone(), rules });
        }
        if let Some(rules) = self.outside_file("global", &self.sources.global)? {
            frames.push(Frame { base: String::new(), rules });
        }
        if let Some(rules) = self.outside_file("system", &self.sources.system)? {
            frames.push(Frame { base: String::new(), rules });
        }
        frames.push(Frame { base: String::new(), rules: builtin_rules() });
        Ok(evaluate(&frames, path, self.sources.ignore_case))
    }
}

/// A file Git opens with `fopen`: None when it is not there (or is not a file); links are followed.
fn read_plain(file: &Path) -> Result<Option<Vec<u8>>, Decline> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(error) => return Err(Decline::transient(format!("{} could not be read ({error})", file.display()))),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT {
        return Err(Decline::new(format!("{} is larger than {} KiB", file.display(), SMALL_WORKING_FILE_LIMIT / 1024)));
    }
    std::fs::read(file)
        .map(Some)
        .map_err(|error| Decline::transient(format!("{} could not be read ({error})", file.display())))
}

/// An in-tree `.gitattributes` (Git opens it without following links): None when it is missing; a link, a folder or a
/// large file is declined.
fn read_checked(file: &Path) -> Result<Option<Vec<u8>>, Decline> {
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(error) => return Err(Decline::transient(format!("{} could not be read ({error})", file.display()))),
    };
    if metadata.file_type().is_symlink() || crate::native::is_reparse_point(file) {
        return Err(Decline::new(format!("{} is a link, which Git does not read", file.display())));
    }
    if !metadata.is_file() {
        return Err(Decline::new(format!("{} is not a file", file.display())));
    }
    read_plain(file)
}

// ---------------------------------------------------------------------------------------------------------------
// What the in-process routes ask

/// The `diff` setting of `path` (a path relative to the checkout, with `/`).
pub(super) fn diff_setting(
    attributes: &Attributes,
    index: &dyn IndexBlobs,
    config: &git2::Config,
    path: &str,
) -> Result<DiffSetting, Decline> {
    let resolved = attributes.resolve(path, index)?;
    resolve(config, resolved.get("diff"))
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

// ---------------------------------------------------------------------------------------------------------------
// Kept for the callers that read attribute files one at a time (the status read)

/// `core.attributesFile` (when set) after the files the selected Git reads that libgit2 may not.
#[allow(dead_code)] // the status read of another lane calls it
pub(crate) fn foreign_files(config: &git2::Config, foreign: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = foreign.to_vec();
    if let Ok(path) = config.get_path("core.attributesfile") {
        files.push(path);
    }
    files
}

/// Git ignores an in-tree `.gitattributes` that is a link; libgit2 may follow it. A link anywhere on the file's way up
/// is a file whose rules the two would read differently.
#[allow(dead_code)] // the status read of another lane calls it
pub(crate) fn check_attribute_files_are_files(repo: &git2::Repository, path: &str) -> Result<(), Decline> {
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

/// The settings of the names a diff or a conversion looks at that `file` (an attribute file at the top of the checkout)
/// makes for `path`, once per name and as the file alone settles them (a later line overrides an earlier one, macros as
/// Git expands them, `!name` kept as an explicit [`Setting::Unspecified`]). A file that does not exist makes none.
#[allow(dead_code)] // the status read of another lane calls it
pub(crate) fn file_settings(file: &Path, path: &str, ignore_case: bool) -> Result<Vec<(String, Setting)>, Decline> {
    const NAMES: [&str; 7] = ["diff", "text", "eol", "crlf", "filter", "ident", "working-tree-encoding"];
    let Some(bytes) = read_plain(file)? else { return Ok(Vec::new()) };
    let frames = [
        Frame { base: String::new(), rules: Arc::new(parse_file(&bytes, true, file)?) },
        Frame { base: String::new(), rules: builtin_rules() },
    ];
    let resolved = evaluate(&frames, path, ignore_case);
    Ok(NAMES.iter().filter(|name| resolved.mentions(name)).map(|name| (name.to_string(), resolved.get(name))).collect())
}

#[cfg(test)]
#[path = "native_attributes_tests.rs"]
mod tests;
