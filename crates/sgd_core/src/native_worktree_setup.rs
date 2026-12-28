//! What a new worktree takes over from the checkout it is made from, so that it lays its files out alike: the patterns of a
//! sparse checkout (`info/sparse-checkout`) and, with `extensions.worktreeConfig`, that checkout's own settings
//! (`config.worktree`, where `git sparse-checkout set` writes).
//!
//! Both are read once, before anything is made, and the new worktree gets what was read. As with Git the settings lose
//! `core.worktree` and a `core.bare` that is true, which speak of the one checkout, and the patterns are taken over only
//! while the sparse checkout is on. Where Git goes on without them, this refuses by name: patterns that cannot be read (Git
//! writes every file then), and an include with a relative path (it is copied as it is and leads nowhere from the new
//! place, so that its settings end without a word).

use crate::native_write::checkout_guards::Change;
use crate::native_write::config_text::{relative_includes, settings_for_a_new_worktree};
use crate::native_write::lock_file::write_whole;
use crate::native_write::sharing;
use crate::native_write::sparse::Rules;
use crate::process::unsupported_error;
use anyhow::Result;
use git2::Repository;
use std::path::Path;

const PATTERNS: &str = "info/sparse-checkout";
const SETTINGS: &str = "config.worktree";

pub(crate) struct TakenOver {
    rules: Rules,
    patterns: Option<Vec<u8>>,
    settings: Option<Vec<u8>>,
}

impl TakenOver {
    pub(crate) fn read(from: &Repository, operation: &str) -> Result<TakenOver> {
        let refused = |reason: String| unsupported_error(operation, format!("{reason}; nothing was changed"));
        let (rules, patterns) = Rules::read_with_file(from, operation)?;
        let config = from.config().map_err(|e| crate::native_write::fatal(&e))?;
        let is_on = |key: &str| crate::config_value::flag(&config, key).map_err(|why| refused(why.to_string()));
        let has_own = is_on("extensions.worktreeconfig")? == Some(true);
        if !rules.is_off() && is_on("index.sparse")? == Some(true) {
            return Err(refused(
                "index.sparse is on, so that the new worktree would get a sparse index, one with whole folders as single \
                 entries. In a terminal, `git config --worktree index.sparse false` and then `git update-index \
                 --force-write-index` turn that off here. What is staged, your files and the sparse checkout stay as they are"
                    .to_string(),
            ));
        }
        let settings = match has_own.then(|| std::fs::read(from.path().join(SETTINGS))) {
            None => None,
            Some(Ok(bytes)) => {
                let includes = relative_includes(&bytes).map_err(|why| refused(format!("{SETTINGS}: {why}")))?;
                if let Some(path) = includes.first() {
                    return Err(refused(format!(
                        "{SETTINGS} includes the file '{path}' by a relative path, which leads nowhere from a new worktree, \
                         so that its settings would not count there. Write the whole path into {SETTINGS} and try again"
                    )));
                }
                let is_bare = is_on("core.bare")? == Some(true);
                Some(
                    settings_for_a_new_worktree(&bytes, is_bare)
                        .map_err(|why| refused(format!("{SETTINGS}: {why}")))?,
                )
            }
            Some(Err(error)) if crate::not_there::is_absent(&error) => None,
            Some(Err(error)) => return Err(refused(format!("{SETTINGS} cannot be read ({error})"))),
        };
        Ok(TakenOver { rules, patterns, settings })
    }

    /// The files of the new worktree, and those that it leaves out.
    pub(crate) fn split(&self, changes: Vec<Change>) -> (Vec<Change>, Vec<Change>) {
        changes.into_iter().partition(|change| self.rules.contains(change.path.as_bytes()))
    }

    /// Into the Git folder of the new worktree, before a repository is opened there.
    pub(crate) fn write(&self, admin: &Path) -> std::io::Result<()> {
        if let Some(bytes) = &self.settings {
            write_whole(&admin.join(SETTINGS), bytes, None)?;
        }
        if let Some(bytes) = &self.patterns {
            sharing::create_folders(&admin.join("info"))?;
            write_whole(&admin.join(PATTERNS), bytes, None)?;
        }
        Ok(())
    }

    /// Whether the new worktree goes by the rules that were read. (An `includeIf` can give it others.)
    pub(crate) fn hold_in(&self, made: &Repository, operation: &str) -> Result<()> {
        let there = Rules::read(made, operation)?;
        if there.is_alike(&self.rules) {
            return Ok(());
        }
        Err(unsupported_error(
            operation,
            "the settings give the new worktree other rules for its sparse checkout than this one has; nothing was changed",
        ))
    }
}
