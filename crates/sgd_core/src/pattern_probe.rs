//! The answers of the pattern rules on their own, for `tests/native_patterns.rs`: a twin asks thousands of patterns, and the
//! public calls would read a whole checkout for each. Compiled for tests only (`pattern-probe`).

use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, ReadOrder, Resolved, Setting, Sources};
use crate::{Git, IgnoreAnswer, RepositoryLocation};
use std::path::PathBuf;

/// Where the attribute files are; `worktree` holds the `.gitattributes` files.
#[derive(Debug, Clone, Default)]
pub struct AttributeFiles {
    pub worktree: PathBuf,
    pub info: Option<PathBuf>,
    pub global: Option<PathBuf>,
    pub ignore_case: bool,
}

/// What `git check-attr -a` prints for each path: the names with `set`, `unset` or the value, sorted by name.
pub fn attributes(files: &AttributeFiles, paths: &[&str]) -> Vec<Result<Vec<(String, String)>, String>> {
    let reader = Attributes::new(Sources {
        system: None,
        global: files.global.clone(),
        info: files.info.clone(),
        worktree: files.worktree.clone(),
        ignore_case: files.ignore_case,
        fallback: IndexFallback::Use,
        order: ReadOrder::FileThenIndex,
    });
    let shown = |resolved: Resolved| {
        let text = |setting| match setting {
            Setting::Set => "set".to_string(),
            Setting::Unset => "unset".to_string(),
            Setting::Unspecified => "unspecified".to_string(),
            Setting::Value(value) => value,
        };
        resolved.all().into_iter().map(|(name, setting)| (name, text(setting))).collect()
    };
    paths.iter().map(|path| reader.resolve(path, &NoIndex).map(shown).map_err(|decline| decline.to_string())).collect()
}

/// [`Git::paths_ignored`] for paths that may not be text.
pub fn ignored(git: &Git, location: &RepositoryLocation, paths: &[Vec<u8>]) -> Vec<IgnoreAnswer> {
    git.paths_ignored_bytes(location, paths)
}

/// Whether the submodule at each path is in use in `repository`; the first is called `n0`, the next `n1`. The error is what a
/// command would say.
pub fn submodules_in_use(repository: &std::path::Path, paths: &[&str]) -> Vec<Result<bool, String>> {
    let repo = git2::Repository::open(repository).expect("a repository");
    let config = repo.config().and_then(|mut config| config.snapshot()).expect("its settings");
    let in_use = crate::submodule_in_use::InUse::of(&repo, &config);
    let answer = |(at, path): (usize, &&str)| in_use.holds(&format!("n{at}"), path.as_bytes());
    paths.iter().enumerate().map(|one| answer(one).map_err(|unusable| unusable.to_string())).collect()
}

/// Whether each path is part of a sparse checkout whose pattern file (not in cone mode) holds `bytes`.
pub fn sparse(bytes: &[u8], ignore_case: bool, paths: &[&[u8]]) -> Vec<bool> {
    let lines = crate::ignore_lines::PatternLines::new(bytes, ignore_case);
    paths.iter().map(|path| lines.contains(path)).collect()
}
