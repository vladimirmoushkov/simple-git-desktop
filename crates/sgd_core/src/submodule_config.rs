//! What `.gitmodules` and the configuration say about submodules, read as Git reads them, and the checks Git makes on
//! what it finds there. A name, a path and an address that come from `.gitmodules` are untrusted input: the repository
//! may be somebody else's. The rules here are Git's own (`submodule-config.c`, `submodule--helper.c`), each with the
//! warning Git prints, so that a refusal reads the same:
//!
//! - a name with a `..` component (or nothing at all) is ignored with a warning, so the submodule is "not found";
//! - an address or a path that begins with `-` is ignored with a warning (it could be read as an option);
//! - `update = !command` in `.gitmodules` is fatal, as is any other unknown value;
//! - a relative address is resolved against the remote of the superproject, as Git's `relative_url` does.

use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::Config;
use std::path::Path;

/// One `[submodule "<name>"]` section of `.gitmodules`, as far as the engine reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    /// As shown: exact unless `not_text` says that the name is not UTF-8.
    pub name: String,
    raw_name: Vec<u8>,
    /// The bytes of the file, which are the ones the index has for the path.
    pub path: Option<Vec<u8>>,
    pub url: Option<String>,
    /// The `update` value as written (`checkout`, `rebase`, `merge`, `none`).
    pub update: Option<String>,
    pub branch: Option<String>,
    /// The first of name, path, address and branch that is not UTF-8. The text above has other characters there, so
    /// nothing may be made or written from it.
    pub not_text: Option<&'static str>,
}

/// The sections of a `.gitmodules` file, with the warnings Git printed while reading them.
#[derive(Debug, Default)]
pub(crate) struct Modules {
    pub entries: Vec<Entry>,
    pub warnings: Vec<String>,
}

/// How a submodule is brought to the recorded commit (`submodule.<name>.update`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Strategy {
    Checkout,
    Rebase,
    Merge,
    None,
    /// `!command`: only ever from the person's own configuration, never run here.
    Command,
}

impl Strategy {
    pub(crate) fn parse(value: &str) -> Option<Strategy> {
        match value {
            "checkout" => Some(Strategy::Checkout),
            "rebase" => Some(Strategy::Rebase),
            "merge" => Some(Strategy::Merge),
            "none" => Some(Strategy::None),
            value if value.starts_with('!') => Some(Strategy::Command),
            _ => None,
        }
    }
}

/// An option-looking value (`-u./payload`): Git does not take it as a path or an address.
pub(crate) fn looks_like_command_line_option(value: &str) -> bool {
    value.starts_with('-')
}

fn is_dir_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// Git's `check_submodule_name`: no empty name, no `..` component (both separators count on Windows).
pub(crate) fn check_submodule_name(name: &str) -> bool {
    !name.is_empty() && !name.split(['/', '\\']).any(|part| part == "..")
}

/// A name that Git would accept but that cannot be a folder name below `.git/modules`: it leaves the folder or names a
/// drive. This is stricter than Git (`/abs` works in Git, as `abs`), because the name becomes a path here.
pub(crate) fn name_is_a_safe_folder(name: &str) -> bool {
    let first = name.chars().next();
    !(first.is_some_and(|c| c == '/' || c == '\\')
        || name.contains(':')
        || name.contains('\0')
        || name.split(['/', '\\']).any(|part| part.is_empty() || part == "." || part == ".."))
}

pub(crate) fn starts_with_dot_slash(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next() == Some('.') && chars.next().is_some_and(is_dir_sep)
}

pub(crate) fn starts_with_dot_dot_slash(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next() == Some('.') && chars.next() == Some('.') && chars.next().is_some_and(is_dir_sep)
}

/// `./x` and `../x`: the addresses that are resolved against the superproject's remote.
pub(crate) fn is_relative_url(value: &str) -> bool {
    starts_with_dot_slash(value) || starts_with_dot_dot_slash(value)
}

fn has_dos_drive_prefix(value: &str) -> bool {
    cfg!(windows)
        && value.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && value.as_bytes().get(1) == Some(&b':')
}

/// Git's `url_is_local_not_ssh`: a path, not `host:path` and not an address with a scheme.
pub(crate) fn url_is_local_not_ssh(url: &str) -> bool {
    let colon = url.find(':');
    let slash = url.find('/');
    match colon {
        None => true,
        Some(colon) => slash.is_some_and(|slash| slash < colon) || has_dos_drive_prefix(url),
    }
}

fn is_absolute_path(path: &str) -> bool {
    path.starts_with('/') || (cfg!(windows) && (path.starts_with('\\') || has_dos_drive_prefix(path)))
}

fn chop_last_dir(remote: &mut String, is_relative: bool) -> Result<bool> {
    if let Some(at) = remote.rfind(is_dir_sep) {
        remote.truncate(at);
        return Ok(false);
    }
    if let Some(at) = remote.rfind(':') {
        remote.truncate(at);
        return Ok(true);
    }
    if is_relative || remote == "." {
        return Err(git_error(format!("fatal: cannot strip one component off url '{remote}'"), 128));
    }
    *remote = ".".to_string();
    Ok(false)
}

/// Git's `relative_url(remote_url, url, up_path)`: `url` (which begins with `./` or `../`) taken relative to the
/// address of the remote. `up_path` (`../../` for a path two folders deep) is put before a relative result.
pub(crate) fn relative_url(remote_url: &str, url: &str, up_path: Option<&str>) -> Result<String> {
    let mut remote = remote_url.to_string();
    if remote.ends_with(is_dir_sep) {
        remote.pop();
    }
    let is_relative = if !url_is_local_not_ssh(&remote) || is_absolute_path(&remote) {
        false
    } else {
        if !starts_with_dot_slash(&remote) && !starts_with_dot_dot_slash(&remote) {
            remote = format!("./{remote}");
        }
        true
    };
    let mut rest = url;
    let mut colon_separated = false;
    loop {
        if starts_with_dot_dot_slash(rest) {
            rest = &rest[3..];
            colon_separated |= chop_last_dir(&mut remote, is_relative)?;
        } else if starts_with_dot_slash(rest) {
            rest = &rest[2..];
        } else {
            break;
        }
    }
    let mut joined = format!("{remote}{}{rest}", if colon_separated { ":" } else { "/" });
    if rest.ends_with('/') {
        joined.pop();
    }
    let out = if starts_with_dot_slash(&joined) { joined[2..].to_string() } else { joined };
    match up_path {
        Some(up) if is_relative => Ok(format!("{up}{out}")),
        _ => Ok(out),
    }
}

/// `../` for every folder of `path` (Git's `get_up_path`).
pub(crate) fn up_path(path: &str) -> String {
    let count = path.trim_end_matches('/').split('/').filter(|part| !part.is_empty()).count();
    "../".repeat(count)
}

/// The refusal for a configuration key that needs something the engine does not do (`submodule.active` pathspecs, an
/// update that rebases, merges or runs a command), raised before anything is written.
pub(crate) fn unsupported(operation: &str, requirement: impl Into<String>) -> anyhow::Error {
    unsupported_error(operation.to_string(), requirement.into())
}

/// Parses a name out of `submodule.<name>.<var>` as Git does: between the first `submodule.` and the last `.`.
fn split_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("submodule.")?;
    let at = rest.rfind('.')?;
    Some((&rest[..at], &rest[at + 1..]))
}

impl Modules {
    /// Reads `file` (missing: empty). A fatal value (`update` that is unknown or a command) is Git's own error.
    pub(crate) fn read(file: &Path) -> Result<Modules> {
        let mut modules = Modules::default();
        let config = match std::fs::symlink_metadata(file) {
            Ok(_) => Config::open(file).map_err(|error| {
                git_error(format!("fatal: unable to read {}: {}", file.display(), error.message()), 128)
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(modules),
            Err(error) => return Err(git_error(format!("fatal: unable to read {}: {error}", file.display()), 128)),
        };
        let mut entries = config
            .entries(Some("^submodule\\."))
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        while let Some(entry) = entries.next() {
            let Ok(entry) = entry else { continue };
            let key = String::from_utf8_lossy(entry.name_bytes()).into_owned();
            let key = key.as_str();
            let Some((name, variable)) = split_key(key) else { continue };
            // (the variable is ASCII, so the raw name is what is between it and `submodule.`)
            let raw_key = entry.name_bytes();
            let raw_name = &raw_key["submodule.".len()..raw_key.len() - variable.len() - 1];
            if !check_submodule_name(name) {
                let warning = format!("warning: ignoring suspicious submodule name: {name}");
                if !modules.warnings.contains(&warning) {
                    modules.warnings.push(warning);
                }
                continue;
            }
            let raw_value = entry.has_value().then(|| entry.value_bytes().to_vec());
            let value = raw_value.as_deref().map(|value| String::from_utf8_lossy(value).into_owned());
            let position = match modules.entries.iter().position(|e| e.raw_name == raw_name) {
                Some(position) => position,
                None => {
                    let not_text = std::str::from_utf8(raw_name).is_err().then_some("name");
                    let raw_name = raw_name.to_vec();
                    modules.entries.push(Entry { name: name.to_string(), raw_name, not_text, ..Entry::default() });
                    modules.entries.len() - 1
                }
            };
            let target = &mut modules.entries[position];
            let ignore_option = |value: &str, warnings: &mut Vec<String>| {
                warnings.push(format!(
                    "warning: ignoring '{key}' which may be interpreted as a command-line option: {value}"
                ));
            };
            if let Some(kind) = ["path", "url", "branch"].into_iter().find(|kind| *kind == variable)
                && raw_value.as_deref().is_some_and(|value| std::str::from_utf8(value).is_err())
            {
                target.not_text.get_or_insert(if kind == "url" { "address" } else { kind });
            }
            match variable {
                "path" => match value {
                    Some(value) if looks_like_command_line_option(&value) => {
                        ignore_option(&value, &mut modules.warnings)
                    }
                    Some(_) if target.path.is_none() => target.path = raw_value,
                    _ => {}
                },
                "url" => match value {
                    Some(value) if looks_like_command_line_option(&value) => {
                        ignore_option(&value, &mut modules.warnings)
                    }
                    Some(value) if target.url.is_none() => target.url = Some(value),
                    _ => {}
                },
                "update" => {
                    if let Some(value) = value {
                        match Strategy::parse(&value) {
                            Some(Strategy::Command) | None => {
                                return Err(git_error(format!("fatal: invalid value for '{key}'"), 128));
                            }
                            Some(_) if target.update.is_none() => target.update = Some(value),
                            Some(_) => {}
                        }
                    }
                }
                "branch" => {
                    if let Some(value) = value
                        && target.branch.is_none()
                    {
                        target.branch = Some(value);
                    }
                }
                _ => {}
            }
        }
        Ok(modules)
    }

    /// Reads the text of a `.gitmodules` that is in a commit (not in the working folder). libgit2 reads a configuration
    /// from a file only, so the text goes to a file of its own in the temporary folder for the time of the read.
    pub(crate) fn read_text(text: &[u8]) -> Result<Modules> {
        let file = std::env::temp_dir().join(format!("sgd-gitmodules-{}", crate::revisions::unique_name()));
        std::fs::write(&file, text)
            .map_err(|error| git_error(format!("fatal: unable to read .gitmodules: {error}"), 128))?;
        let read = Modules::read(&file);
        let _ = std::fs::remove_file(&file);
        read
    }

    /// The section that declares `path` (Git's `submodule_from_path`).
    pub(crate) fn by_path(&self, path: &[u8]) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.path.as_deref() == Some(path))
    }

    /// Text for the top of an error: the warnings Git prints before its fatal line.
    pub(crate) fn with_warnings(&self, message: &str) -> String {
        if self.warnings.is_empty() { message.to_string() } else { format!("{}\n{message}", self.warnings.join("\n")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_a_dotdot_component_are_refused() {
        for refused in ["", "..", "../evil", "a/../b", "a/..", "x\\..\\y", "a/../"] {
            assert!(!check_submodule_name(refused), "{refused}");
        }
        for fine in ["a..b", "a/b", ".hidden", "...", "a/...", "/abs", "a.b/c", "..a", "a../b"] {
            assert!(check_submodule_name(fine), "{fine}");
        }
        assert!(!name_is_a_safe_folder("/abs"));
        assert!(!name_is_a_safe_folder("C:/x"));
        assert!(!name_is_a_safe_folder("a//b"));
        assert!(name_is_a_safe_folder("libs/web"));
        assert!(name_is_a_safe_folder("a..b"));
    }

    #[test]
    fn relative_addresses_resolve_as_git_resolves_them() {
        let cases = [
            ("https://example.com/org/super.git", "../lib.git", "https://example.com/org/lib.git"),
            ("https://example.com/org/super.git", "./lib.git", "https://example.com/org/super.git/lib.git"),
            ("https://example.com/org/super.git/", "../../x/lib", "https://example.com/x/lib"),
            ("git@example.com:org/super.git", "../lib.git", "git@example.com:org/lib.git"),
            ("git@example.com:super.git", "../lib.git", "git@example.com:lib.git"),
            ("/srv/repos/super", "../lib", "/srv/repos/lib"),
            ("C:/repos/super", "../lib", "C:/repos/lib"),
            ("../upstream/super", "../lib", "../upstream/lib"),
            ("super", "../lib", "lib"),
        ];
        for (remote, url, expected) in cases {
            assert_eq!(relative_url(remote, url, None).unwrap(), expected, "{remote} + {url}");
        }
        assert_eq!(relative_url("../a/super", "../lib", Some("../../")).unwrap(), "../../../a/lib");
        assert_eq!(relative_url("/a/super", "../lib", Some("../../")).unwrap(), "/a/lib");
        assert!(relative_url("super", "../../lib", None).is_err());
        assert_eq!(up_path("libs/web"), "../../");
        assert_eq!(up_path("web/"), "../");
    }

    #[test]
    fn keys_split_at_the_last_dot() {
        assert_eq!(split_key("submodule.libs/web.url"), Some(("libs/web", "url")));
        assert_eq!(split_key("submodule.a.b.path"), Some(("a.b", "path")));
        assert_eq!(split_key("submodule.url"), None);
    }
}
