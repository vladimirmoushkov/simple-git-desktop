//! `submodule.recurse` where Git moves the submodules along with a write of the checkout: a switch, and the abort of a pick
//! that goes back over several commits. The engine leaves them where they are, as Git does without the setting, and says so
//! here. (A merge, a pick, a stash and an undo leave them with the setting too: `native_submodule_recurse`.)

use std::path::Path;

use git2::{Oid, Repository};

use super::checkout_guards::{self, Change};
use crate::config_value;
use crate::other_repository;
use crate::submodule_config::Modules;
use crate::submodule_folder::SubmoduleFolder;
use crate::submodule_in_use::InUse;

const GITLINK: u32 = 0o160000;
/// How many of them are named.
const NAMED: usize = 3;

/// After a write that brought `changes` into the files of `repo`: what is to be known of the submodules that Git would have
/// moved. None without the setting, and when no submodule that is checked out here had to move.
pub(crate) fn note(repo: &Repository, changes: &[Change]) -> Option<String> {
    let moved: Vec<(&str, Oid)> = changes
        .iter()
        .filter_map(|change| match (change.old, change.new) {
            (Some((_, GITLINK)), Some((id, GITLINK))) => Some((change.path.as_str(), id)),
            _ => None,
        })
        .collect();
    if moved.is_empty() {
        return None;
    }
    let config = repo.config().and_then(|mut config| config.snapshot()).ok()?;
    if !matches!(config_value::flag(&config, "submodule.recurse"), Ok(Some(true))) {
        return None;
    }
    let worktree = repo.workdir()?;
    let modules = Modules::read(&worktree.join(".gitmodules")).ok()?;
    let in_use = InUse::of(repo, &config);
    let mut untold = None;
    let left: Vec<&str> = moved
        .into_iter()
        .filter(|(path, now)| {
            let name = modules.by_path(path.as_bytes()).map(|entry| entry.name.as_str());
            is_checked_out_elsewhere(worktree, path, *now)
                && name.is_some_and(|name| {
                    in_use.holds(name, path.as_bytes()).unwrap_or_else(|unusable| {
                        untold.get_or_insert_with(|| not_told(path, &unusable));
                        false
                    })
                })
        })
        .map(|(path, _)| path)
        .collect();
    if left.is_empty() { untold } else { Some(words(&left)) }
}

/// Git stops at such a setting before it switches.
fn not_told(path: &str, unusable: &config_value::Unusable) -> String {
    format!("submodule.recurse is on, but it can't be told whether the submodule '{path}' is in use. {unusable}")
}

/// [`note`] after a way back from the commit `from` to `to`.
pub(crate) fn note_between(repo: &Repository, from: Oid, to: Oid) -> Option<String> {
    let tree = |id: Oid| repo.find_commit(id).and_then(|commit| commit.tree()).ok();
    let (from, to) = (tree(from)?, tree(to)?);
    note(repo, &checkout_guards::changes(repo, Some(&from), &to).ok()?)
}

/// Whether the submodule's folder has a repository that is not at `now`.
fn is_checked_out_elsewhere(worktree: &Path, path: &str, now: Oid) -> bool {
    let Some(folder) = SubmoduleFolder::to_read(worktree, path) else { return false };
    if folder.join(".git").symlink_metadata().is_err() {
        return false;
    }
    // (one that can't be read stays where it is, too)
    let at = other_repository::open(&folder).ok().and_then(|inside| inside.head().ok()?.target());
    at != Some(now)
}

fn words(left: &[&str]) -> String {
    let names = left.iter().take(NAMED).map(|path| format!("'{path}'")).collect::<Vec<_>>().join(", ");
    let more = left.len().saturating_sub(NAMED);
    let names = if more > 0 { format!("{names} and {more} more") } else { names };
    match left.len() {
        1 => format!(
            "submodule.recurse is on, but the submodule {names} was not moved to the commit recorded here. It shows as changed, \
             and staging it would record the commit it is at now; \"Check out recorded\" moves it"
        ),
        _ => format!(
            "submodule.recurse is on, but the submodules {names} were not moved to the commits recorded here. They show as \
             changed, and staging them would record the commits they are at now; \"Check out recorded\" moves them"
        ),
    }
}
