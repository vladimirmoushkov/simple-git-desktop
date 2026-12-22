//! Configuration writes: `git config [--local|--global] <key> <value>` and `--unset`.
//!
//! The file written is the one Git writes: the repository's `config` in the common folder for [`ConfigScope::Local`];
//! for [`ConfigScope::Global`] `GIT_CONFIG_GLOBAL` when the environment names one, else `~/.gitconfig`, except that
//! Git writes `$XDG_CONFIG_HOME/git/config` when `~/.gitconfig` does not exist and that file does. The file is
//! opened by its own path (libgit2 locks `<file>.lock` exclusively, writes and renames), never through the search
//! paths, which for `GIT_CONFIG_GLOBAL` point at a generated include file. A file that does not exist is created,
//! with its folder.
//!
//! libgit2 rewrites the changed entry in place and keeps the rest of the file as it is; Git does the same, so
//! comments and unrelated sections survive. A value Git would quote is quoted (leading or trailing blanks, `#`, `;`,
//! `"`, `\`, a newline: the oracle tests read each one back with Git).

use super::config_text::{ConfigEdit, count_of, unset_all};
use crate::Git;
use crate::model::RepositoryLocation;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::Config;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigScope {
    Local,
    Global,
}

fn target(git: &Git, location: Option<&RepositoryLocation>, scope: ConfigScope) -> Result<PathBuf> {
    match scope {
        ConfigScope::Local => {
            let Some(location) = location else {
                return Err(git_error("fatal: --local can only be used inside a git repository", 128));
            };
            Ok(location.common_directory.join("config"))
        }
        ConfigScope::Global => {
            let context = git.config_context();
            if let Err(reason) = context.activate() {
                return Err(unsupported_error("change the Git settings", reason.reason().to_string()));
            }
            let files = context.locations().config_global;
            if git.variable("GIT_CONFIG_GLOBAL").is_some() {
                return files.first().cloned().ok_or_else(|| {
                    unsupported_error(
                        "change the Git settings",
                        "GIT_CONFIG_GLOBAL names no file (it is empty or the null device)".to_string(),
                    )
                });
            }
            // without the variable: [xdg, home] in that order (see `ConfigContext`)
            let (xdg, home) = (files.first(), files.get(1));
            match (xdg, home) {
                (Some(xdg), Some(home)) if !home.exists() && xdg.exists() => Ok(xdg.clone()),
                (_, Some(home)) => Ok(home.clone()),
                (Some(xdg), None) => Ok(xdg.clone()),
                _ => Err(git_error("fatal: $HOME not set", 128)),
            }
        }
    }
}

fn open(path: &std::path::Path, create: bool) -> Result<Option<Config>> {
    if !path.exists() {
        if !create {
            return Ok(None);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| git_error(format!("fatal: {e}"), 128))?;
        }
        // An empty file: libgit2 opens a file that exists; the lock-and-rename write then fills it.
        super::lock_file::create_exclusive(path)
            .map(drop)
            .or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) })
            .map_err(|e| git_error(format!("fatal: {e}"), 128))?;
    }
    Config::open(path).map(Some).map_err(|e| super::fatal(&e))
}

/// Sets `key` to `value`, or removes it for `None`. Returns whether anything was removed (`--unset` of a key that is
/// not there changes nothing and is not an error). A lock held by another Git program is `LockHeld`.
pub fn set_config(
    git: &Git,
    location: Option<&RepositoryLocation>,
    scope: ConfigScope,
    key: &str,
    value: Option<&str>,
) -> Result<bool> {
    let path = target(git, location, scope)?;
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    let wrap = |e: git2::Error| {
        if super::is_locked(&e) || lock.exists() && e.class() == git2::ErrorClass::Os {
            super::lock_error(
                "change the settings",
                format!("{}.lock", path.file_name().unwrap_or_default().to_string_lossy()),
            )
        } else {
            super::fatal(&e)
        }
    };
    match value {
        Some(value) => {
            let mut config = open(&path, true)?.expect("created");
            if let Err(e) = config.set_str(key, value) {
                return Err(wrap(e));
            }
            Ok(false)
        }
        None => unset(&path, key),
    }
}

/// `git config --unset <key>` of the file at `path`. The text is edited as Git edits it: a section left with nothing in
/// it goes too (libgit2 keeps its header). True when the setting was there; several of them are Git's error.
fn unset(path: &Path, key: &str) -> Result<bool> {
    const OP: &str = "change the settings";
    if !path.exists() {
        return Ok(false);
    }
    // the section and the variable are read in any case of letters, a subsection as it is written
    let Some((section, rest)) = key.split_once('.') else {
        return Err(git_error(format!("error: key does not contain a section: {key}"), 1));
    };
    let (subsection, variable) = match rest.rsplit_once('.') {
        Some((subsection, variable)) => (Some(subsection), variable),
        None => (None, rest),
    };
    let mut name = section.to_ascii_lowercase();
    if let Some(subsection) = subsection {
        name.push('.');
        name.push_str(subsection);
    }
    name.push('.');
    name.push_str(&variable.to_ascii_lowercase());
    let held = ConfigEdit::begin_file(path, OP)?;
    let bad = || git_error(format!("fatal: bad config file {}", path.display()), 128);
    match count_of(held.text(), &name).ok_or_else(bad)? {
        0 => Ok(false),
        1 => {
            let edited = unset_all(held.text(), &name).map_err(|_| bad())?.ok_or_else(bad)?;
            held.commit(&edited)?;
            Ok(true)
        }
        _ => Err(git_error(format!("warning: {key} has multiple values"), 5)),
    }
}

/// The value of `key` in the file of `scope` alone (like `git config --local|--global --get`).
pub fn get_config(
    git: &Git,
    location: Option<&RepositoryLocation>,
    scope: ConfigScope,
    key: &str,
) -> Result<Option<String>> {
    let path = target(git, location, scope)?;
    let Some(config) = open(&path, false)? else { return Ok(None) };
    match config.get_string(key) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(super::fatal(&e)),
    }
}
