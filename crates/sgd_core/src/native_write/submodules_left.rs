//! `submodule.recurse` where Git moves the submodules along with a write of the checkout: a switch, a pull, and the abort of a
//! pick that goes back over several commits. The engine leaves them where they are, as Git does without the setting, and says
//! so here. (A merge, a pick, a stash and an undo leave them with the setting too: `native_submodule_recurse`.)

use git2::{Config, Oid, Repository};

use super::checkout_guards::{self, Change};
use crate::config_value;
use crate::other_repository;
use crate::submodule_config::{Entry, Modules, Strategy};
use crate::submodule_folder::SubmoduleFolder;
use crate::submodule_in_use::InUse;

const GITLINK: u32 = 0o160000;
/// How many of them are named.
const NAMED: usize = 3;

/// After a write that brought `changes` into the files of `repo`: what is to be known of the submodules that Git would have
/// moved or checked out. Nothing without the setting, and when there is no such submodule.
pub(crate) fn notes(repo: &Repository, changes: &[Change]) -> Vec<String> {
    told(repo, changes).unwrap_or_default()
}

/// [`notes`] after a way back from the commit `from` to `to`.
pub(crate) fn notes_between(repo: &Repository, from: Oid, to: Oid) -> Vec<String> {
    let tree = |id: Oid| repo.find_commit(id).and_then(|commit| commit.tree()).ok();
    let changes = tree(from).zip(tree(to)).map(|(from, to)| checkout_guards::changes(repo, Some(&from), &to));
    changes.and_then(Result::ok).map(|changes| notes(repo, &changes)).unwrap_or_default()
}

fn told(repo: &Repository, changes: &[Change]) -> Option<Vec<String>> {
    let recorded: Vec<(&str, Oid)> = changes
        .iter()
        .filter_map(|change| match change.new {
            Some((id, GITLINK)) => Some((change.path.as_str(), id)),
            _ => None,
        })
        .collect();
    if recorded.is_empty() {
        return None;
    }
    let config = repo.config().and_then(|mut config| config.snapshot()).ok()?;
    match config_value::flag(&config, "submodule.recurse") {
        Ok(Some(true)) => {}
        Ok(_) => return None,
        // (Git stops at it before it switches)
        Err(unusable) => return Some(vec![format!("the submodules were left where they are. {unusable}")]),
    }
    let worktree = repo.workdir()?;
    let modules = Modules::read(&worktree.join(".gitmodules")).ok()?;
    let in_use = InUse::of(repo, &config);
    let (mut left, mut away, mut untold) = (Vec::new(), Vec::new(), None);
    for (path, now) in recorded {
        let (Some(entry), Some(folder)) = (modules.by_path(path.as_bytes()), SubmoduleFolder::to_read(worktree, path))
        else {
            continue;
        };
        match in_use.holds(&entry.name, path.as_bytes()) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(unusable) => {
                untold.get_or_insert_with(|| not_told(path, &unusable));
                continue;
            }
        }
        if folder.join(".git").symlink_metadata().is_ok() {
            // (one that can't be read stays where it is, too)
            let at = other_repository::open(&folder).ok().and_then(|inside| inside.head().ok()?.target());
            if at != Some(now) {
                left.push((path, entry));
            }
        } else {
            away.push(path);
        }
    }
    let mut notes: Vec<String> = untold.into_iter().collect();
    if !left.is_empty() {
        let held = left.iter().find_map(|(path, entry)| Some((*path, other_update(&config, entry)?)));
        let paths: Vec<&str> = left.iter().map(|(path, _)| *path).collect();
        notes.push(not_moved(&paths, held));
    }
    if !away.is_empty() {
        notes.push(not_there(&away));
    }
    Some(notes)
}

/// The submodule's `update` when it is not the usual one: "Check out recorded" does not move it then.
fn other_update(config: &Config, entry: &Entry) -> Option<String> {
    let own = config_value::text(config, &format!("submodule.{}.update", entry.name)).ok().flatten();
    own.or_else(|| entry.update.clone()).filter(|update| Strategy::parse(update) != Some(Strategy::Checkout))
}

fn names(paths: &[&str]) -> String {
    let some = paths.iter().take(NAMED).map(|path| format!("'{path}'")).collect::<Vec<_>>().join(", ");
    match paths.len().saturating_sub(NAMED) {
        0 => some,
        more => format!("{some} and {more} more"),
    }
}

/// `held`: the first whose `update` is another than the usual, and that.
fn not_moved(paths: &[&str], held: Option<(&str, String)>) -> String {
    let names = names(paths);
    let (text, them) = match paths.len() {
        1 => (
            format!(
                "submodule.recurse is on, but the submodule {names} was not moved to the commit recorded here. It shows as \
                 changed, and staging it would record the commit it is at now"
            ),
            "it",
        ),
        _ => (
            format!(
                "submodule.recurse is on, but the submodules {names} were not moved to the commits recorded here. They show \
                 as changed, and staging them would record the commits they are at now"
            ),
            "them",
        ),
    };
    match held {
        None => format!("{text}; \"Check out recorded\" moves {them}"),
        Some((path, update)) => {
            format!("{text}; \"Check out recorded\" does not move '{path}' while its update setting is {update}")
        }
    }
}

/// Git stops at such a setting before it switches.
fn not_told(path: &str, unusable: &config_value::Unusable) -> String {
    format!("submodule.recurse is on, but it can't be told whether the submodule '{path}' is in use. {unusable}")
}

fn not_there(paths: &[&str]) -> String {
    let names = names(paths);
    match paths.len() {
        1 => format!(
            "submodule.recurse is on, but the submodule {names} is not checked out; \"Initialize\" checks it out"
        ),
        _ => format!(
            "submodule.recurse is on, but the submodules {names} are not checked out; \"Initialize\" checks them out"
        ),
    }
}
