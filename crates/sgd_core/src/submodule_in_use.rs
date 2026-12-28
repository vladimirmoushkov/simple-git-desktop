//! Which submodules of a repository are in use (gitsubmodules(7), "Active submodules"): `submodule.<name>.active` where that
//! is set, else the path patterns of `submodule.active` (`git clone --recurse-submodules` writes the pattern `.`), else
//! whether the submodule has an address.
//!
//! The patterns are the ones Git's commands take for paths (gitglossary(7), "pathspec").
//! `tests/native_submodule_active.rs` holds the answers against Git's.

use std::path::Path;

use git2::{Config, Repository};

use crate::config_value::{self, Read, Unusable, Why};
use crate::path_rule::{Asked, PathRule, TextRule};

const PATTERNS: &str = "submodule.active";

/// What a pattern with a `\` is refused with on Windows: Git for Windows fails on some of them, and what it takes in with
/// the others isn't known (`a_backslash_in_a_pattern_never_gets_another_answer_than_gits` prints it). Elsewhere it is followed.
const BACKSLASH: &str = "a '\\' in it isn't followed on Windows; write '/' in place of it";

fn not_for_windows(text: &[u8]) -> bool {
    cfg!(windows) && text.contains(&b'\\')
}

/// The signs that Git keeps for later after the `:` of a pattern.
const RESERVED: &[u8] = b"\"#%&',-;<=>@_`~";

pub(crate) struct InUse<'a> {
    config: &'a Config,
    /// `submodule.active` is there: without a path, only what is in use is initialized then.
    pub(crate) has_patterns: bool,
    /// None: the address decides.
    patterns: Read<Option<Vec<Pattern>>>,
}

impl<'a> InUse<'a> {
    pub(crate) fn of(repo: &Repository, config: &'a Config) -> InUse<'a> {
        let values = config_value::all(config, PATTERNS);
        let has_patterns = !matches!(&values, Ok(values) if values.is_empty());
        let patterns = values.and_then(|values| {
            // (one without a value: Git asks for the address, as if none were there)
            let texts: Option<Vec<&[u8]>> = values.iter().map(|value| value.value.as_deref()).collect();
            let Some(texts) = texts.filter(|texts| !texts.is_empty()) else { return Ok(None) };
            let read = |text: &[u8]| Pattern::read(text, repo.workdir()).map_err(|wrong| not_usable(text, wrong));
            texts.into_iter().map(read).collect::<Read<Vec<Pattern>>>().map(Some)
        });
        InUse { config, has_patterns, patterns }
    }

    /// Whether the submodule `name` at `path` is in use. The error names the setting that would decide it and can't be used;
    /// one that is not asked for is in nobody's way.
    pub(crate) fn holds(&self, name: &str, path: &[u8]) -> Read<bool> {
        let key = |key: &str| format!("submodule.{name}.{key}");
        if let Some(own) = config_value::flag(self.config, &key("active"))? {
            return Ok(own);
        }
        match &self.patterns {
            Ok(Some(patterns)) => {
                let named = |excludes: bool| {
                    patterns.iter().filter(|pattern| pattern.excludes == excludes).any(|pattern| pattern.matches(path))
                };
                Ok((patterns.iter().all(|pattern| pattern.excludes) || named(false)) && !named(true))
            }
            // (an address that is not text is an address)
            Ok(None) => Ok(config_value::setting(self.config, &key("url"))?.is_some()),
            Err(unusable) => Err(unusable.clone()),
        }
    }
}

fn not_usable(pattern: &[u8], wrong: String) -> Unusable {
    Unusable { setting: PATTERNS.to_string(), why: Why::NotPattern(config_value::shown(pattern), wrong) }
}

/// Whether adding a submodule at `path` leaves it to `submodule.active` that it is in use. `git submodule add` holds each
/// value against the path as it is written: one that names a folder (`.` too), or begins with `:`, does not count there.
pub(crate) fn takes_in(config: &Config, path: &str) -> Read<bool> {
    let values = config_value::all(config, PATTERNS)?;
    let values: Vec<&[u8]> = values.iter().filter_map(|value| value.value.as_deref()).collect();
    if let Some(value) = values.iter().find(|value| not_for_windows(value)) {
        return Err(not_usable(value, BACKSLASH.to_string()));
    }
    Ok(values.into_iter().any(|value| TextRule::new(value, false).matches(path.as_bytes())))
}

#[derive(Debug)]
struct Pattern {
    excludes: bool,
    fold: bool,
    /// Matches itself and everything below it; empty for the whole repository.
    path: Vec<u8>,
    wild: Wild,
}

#[derive(Debug)]
enum Wild {
    /// No wildcard in it, or none that counts.
    No,
    Text(TextRule),
    /// `:(glob)`: `*` ends at a `/`. The bytes before the first wildcard are compared by themselves, and what follows is a
    /// pattern of its own (so `a**` reaches into folders).
    Folders(usize, PathRule),
}

impl Pattern {
    /// The error says what is wrong with it.
    fn read(text: &[u8], worktree: Option<&Path>) -> Result<Pattern, String> {
        if text.is_empty() {
            return Err("it is empty; '.' stands for every path".to_string());
        }
        if not_for_windows(text) {
            return Err(BACKSLASH.to_string());
        }
        let (mut excludes, mut fold, mut literal, mut glob, mut from_top) = (false, false, false, false, false);
        let path = match text {
            [b':', b'(', rest @ ..] => {
                let end = rest.iter().position(|byte| *byte == b')').ok_or("a ')' is missing in it")?;
                for word in rest[..end].split(|byte| *byte == b',') {
                    match word {
                        b"" => {}
                        b"top" => from_top = true,
                        b"exclude" => excludes = true,
                        b"icase" => fold = true,
                        b"literal" => literal = true,
                        b"glob" => glob = true,
                        other => {
                            return Err(format!("'{}' is no word that is followed there", config_value::shown(other)));
                        }
                    }
                }
                if literal && glob {
                    return Err("'literal' and 'glob' exclude each other".to_string());
                }
                &rest[end + 1..]
            }
            [b':', rest @ ..] => {
                let marks = rest.iter().take_while(|byte| matches!(byte, b'/' | b'!' | b'^')).count();
                excludes = rest[..marks].iter().any(|byte| *byte != b'/');
                from_top = rest[..marks].contains(&b'/');
                match &rest[marks..] {
                    [b':', path @ ..] => path,
                    [mark, ..] if RESERVED.contains(mark) => {
                        return Err(format!("'{}' has no meaning after the ':'", char::from(*mark)));
                    }
                    path => path,
                }
            }
            path => path,
        };
        // (`:/` and `top` take the path as it is written: `:/./sub` names nothing)
        let path =
            if from_top { path.to_vec() } else { inside(path, worktree).ok_or("it leads out of the repository")? };
        let wild = match path.iter().position(|byte| b"*?[\\".contains(byte)) {
            Some(first) if glob => Wild::Folders(first, PathRule::new(&[b"/", &path[first..]].concat(), fold)),
            Some(_) if !literal => Wild::Text(TextRule::new(&path, fold)),
            _ => Wild::No,
        };
        Ok(Pattern { excludes, fold, path, wild })
    }

    fn matches(&self, path: &[u8]) -> bool {
        let starts = |with: &[u8]| {
            path.get(..with.len())
                .is_some_and(|start| if self.fold { start.eq_ignore_ascii_case(with) } else { start == with })
        };
        // (a submodule is a folder: a `/` at the end fits, too)
        let named = self.path.strip_suffix(b"/").unwrap_or(&self.path);
        if self.path.is_empty() || (starts(named) && path.get(named.len()).is_none_or(|byte| *byte == b'/')) {
            return true;
        }
        match &self.wild {
            Wild::No => false,
            Wild::Text(rule) => rule.matches(path),
            Wild::Folders(first, rule) => {
                starts(&self.path[..*first]) && rule.matches(&Asked::new(&path[*first..], false))
            }
        }
    }
}

/// `path` from the top of the repository, without `.`, `..` and doubled slashes, a `/` at its end kept. None: it leads out.
fn inside(path: &[u8], worktree: Option<&Path>) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(path).ok();
    let is_absolute = path.starts_with(b"/") || text.is_some_and(|text| Path::new(text).is_absolute());
    let below = if is_absolute { text.and_then(|text| below_worktree(text, worktree?))? } else { path.to_vec() };
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in below.split(|byte| *byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    let mut clean = parts.join(&b'/');
    if path.ends_with(b"/") && !clean.is_empty() {
        clean.push(b'/');
    }
    Some(clean)
}

fn below_worktree(absolute: &str, worktree: &Path) -> Option<Vec<u8>> {
    let below = Path::new(absolute).strip_prefix(worktree).ok()?;
    let parts: Option<Vec<&str>> = below.components().map(|part| part.as_os_str().to_str()).collect();
    Some(parts?.join("/").into_bytes())
}
