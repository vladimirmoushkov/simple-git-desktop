//! Which changes of submodules Git leaves out of a list, and how much of one it looks at: the word `all`, `dirty`,
//! `untracked` or `none` of an `ignore` setting (git-config(1), gitmodules(5)). One rule for the files of a commit, of two
//! branches, of a stash and for the text of a submodule's change.
//!
//! For one submodule the first of these that is set counts:
//!
//! 1. `submodule.<name>.ignore` in the configuration: its last value;
//! 2. `ignore` in `.gitmodules`: the last word Git knows, of the last section with the path. The file is the one in the
//!    working folder, else the one in the index, else the one of HEAD, whatever the shown commits have;
//! 3. `diff.ignoreSubmodules` in the configuration.
//!
//! The name comes from `.gitmodules`. In a bare repository, and while `.gitmodules` is in conflict, there is none, so only
//! the third counts. A word that Git does not know stops it in the configuration and is passed over in `.gitmodules`.
//! `diff.ignoreSubmodules` is checked for every list, the other two only when a submodule is among the changes.
//! Only `all` leaves a change between two commits out, and never one from or to a file.
//! (tests/native_ignored_submodules.rs)

use crate::native::{TreeDelta, config_bool, same_path};
use crate::submodule_config::{Modules, Recorded, recorded_gitmodules};
use crate::{Git, RepositoryLocation};
use git2::{Config, ErrorCode, Repository};
use std::collections::HashSet;

/// What Git does not look at in a submodule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ignore {
    /// Nothing is looked at, not even which commit is recorded or checked out.
    All,
    /// The files in its folder.
    Dirty,
    /// The files in its folder that are not tracked. (What `git diff` does without a rule.)
    Untracked,
    None,
}

impl Ignore {
    /// (in this spelling only)
    pub(crate) fn parse(word: &[u8]) -> Option<Ignore> {
        match word {
            b"all" => Some(Ignore::All),
            b"dirty" => Some(Ignore::Dirty),
            b"untracked" => Some(Ignore::Untracked),
            b"none" => Some(Ignore::None),
            _ => None,
        }
    }
}

/// What a list does with a submodule that a setting hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hidden {
    /// As Git's lists do.
    LeftOut,
    /// It is a row like the others, and the caller says that Git hides it.
    Listed,
}

/// The submodules among the changes of a list, by path.
#[derive(Debug, Default)]
pub(crate) struct Submodules {
    /// Whose pointer was added, deleted or moved.
    pub changed: HashSet<Vec<u8>>,
    /// Those of `changed` that Git leaves out.
    pub hidden: HashSet<Vec<u8>>,
}

fn is_pointer_only(delta: &TreeDelta) -> bool {
    [delta.old, delta.new].iter().flatten().all(|(_, mode)| mode & 0o170_000 == 0o160_000)
}

/// The submodules among `deltas`. Err: what stops Git, or what could not be read. `config`: see [`settings_of`].
pub(crate) fn among(
    git: &Git,
    location: &RepositoryLocation,
    config: &Config,
    deltas: &[TreeDelta],
) -> Result<Submodules, String> {
    let general = general(config)?;
    let mut found = Submodules::default();
    let mut rules = None;
    for delta in deltas.iter().filter(|delta| is_pointer_only(delta)) {
        let rules = match &rules {
            Some(rules) => rules,
            None => rules.insert(Rules::read(git, location, config, general)?),
        };
        if rules.of(&delta.path)? == Some(Ignore::All) {
            found.hidden.insert(delta.path.clone());
        }
        found.changed.insert(delta.path.clone());
    }
    Ok(found)
}

/// Takes the submodules that Git leaves out from `deltas`, before renames are paired: a submodule that moved from a path
/// with `ignore = all` is an added one then.
pub(crate) fn leave_out(
    git: &Git,
    location: &RepositoryLocation,
    config: &Config,
    deltas: &mut Vec<TreeDelta>,
) -> Result<Submodules, String> {
    let found = among(git, location, config, deltas)?;
    if !found.hidden.is_empty() {
        deltas.retain(|delta| !(is_pointer_only(delta) && found.hidden.contains(&delta.path)));
    }
    Ok(found)
}

/// The rule for the submodule at `path`.
pub(crate) fn rule_of(
    git: &Git,
    location: &RepositoryLocation,
    config: &Config,
    path: &str,
) -> Result<Option<Ignore>, String> {
    rules(git, location, config)?.of(path.as_bytes())
}

/// The rules of the checkout, for more than one submodule: `.gitmodules` is read once.
pub(crate) fn rules(git: &Git, location: &RepositoryLocation, config: &Config) -> Result<Rules, String> {
    Rules::read(git, location, config, general(config)?)
}

/// The configuration of the checkout. A handle on the common folder of a linked worktree reads the main worktree's
/// `config.worktree`, not the linked one's.
pub(crate) fn settings_of(git: &Git, location: &RepositoryLocation, repo: &Repository) -> Option<Config> {
    let config = repo.config().ok()?;
    let is_linked = !same_path(&location.common_directory, &location.git_directory);
    if !is_linked || config_bool(&config, "extensions.worktreeConfig") != Some(true) {
        return Some(config);
    }
    let lease = git.engine().open(git, location.command_directory(), location)?;
    crate::config_value::as_they_are(lease.repository()).ok()
}

/// What decides about more than one submodule.
pub(crate) struct Rules {
    general: Option<Ignore>,
    /// None: no submodule has a name.
    declared: Option<Modules>,
    /// The `submodule.<name>.ignore` of the configuration, in the order Git reads them.
    own: Vec<Value>,
}

impl Rules {
    fn read(
        git: &Git,
        location: &RepositoryLocation,
        config: &Config,
        general: Option<Ignore>,
    ) -> Result<Rules, String> {
        let declared = declared(git, location)?;
        let mut own = Vec::new();
        if declared.is_some() {
            let mut entries = config.entries(None).map_err(unreadable)?;
            while let Some(entry) = entries.next() {
                let entry = entry.map_err(unreadable)?;
                if crate::config_value::is_submodule_ignore(entry.name_bytes()) {
                    own.push(Value::of(entry));
                }
            }
        }
        Ok(Rules { general, declared, own })
    }

    pub(crate) fn of(&self, path: &[u8]) -> Result<Option<Ignore>, String> {
        let entries = self.declared.iter().flat_map(|modules| &modules.entries);
        let Some(entry) = entries.rev().find(|entry| entry.path.as_deref() == Some(path)) else {
            return Ok(self.general);
        };
        let key = [b"submodule.", entry.raw_name(), b".ignore"].concat();
        if let Some(value) = self.own.iter().rfind(|value| value.name == key) {
            return value.word(&String::from_utf8_lossy(&key)).map(Some);
        }
        Ok(entry.ignore.or(self.general))
    }
}

/// `diff.ignoreSubmodules`: the last value; one that Git does not know stops it, also when another follows.
fn general(config: &Config) -> Result<Option<Ignore>, String> {
    const NAME: &str = "diff.ignoreSubmodules";
    // (a look at one name is quick, and mostly there is none)
    match config.get_entry(NAME) {
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(error)),
        Ok(_) => {}
    }
    let mut entries = config.multivar(NAME, None).map_err(unreadable)?;
    let mut last = None;
    while let Some(entry) = entries.next() {
        last = Some(Value::of(entry.map_err(unreadable)?).word(NAME)?);
    }
    Ok(last)
}

fn unreadable(error: git2::Error) -> String {
    format!("fatal: the configuration can't be read: {}", crate::config_value::said(&error))
}

/// One value of the configuration.
struct Value {
    name: Vec<u8>,
    text: Option<Vec<u8>>,
    file: Option<String>,
}

impl Value {
    fn of(entry: &git2::ConfigEntry<'_>) -> Value {
        Value {
            name: entry.name_bytes().to_vec(),
            text: entry.has_value().then(|| entry.value_bytes().to_vec()),
            file: crate::config_value::file_of(entry),
        }
    }

    /// `name`: as a person writes it.
    fn word(&self, name: &str) -> Result<Ignore, String> {
        let file = self.file.as_ref().map_or_else(String::new, |file| format!(" in the file \"{file}\""));
        let Some(text) = &self.text else { return Err(format!("fatal: missing value for '{name}'{file}")) };
        Ignore::parse(text).ok_or_else(|| {
            let text = String::from_utf8_lossy(text);
            format!("fatal: bad value '{text}' for '{name}'{file}: it is all, dirty, untracked or none")
        })
    }
}

#[cfg(test)]
thread_local! {
    /// How often `.gitmodules` was asked for.
    static DECLARATIONS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The `.gitmodules` that counts. None: Git reads none.
fn declared(git: &Git, location: &RepositoryLocation) -> Result<Option<Modules>, String> {
    #[cfg(test)]
    DECLARATIONS_READ.with(|count| count.set(count.get() + 1));
    let Some(worktree) = &location.worktree_path else { return Ok(None) };
    // (a handle on the checkout: the index and HEAD are the worktree's own)
    let lease = git
        .engine()
        .open(git, location.command_directory(), location)
        .ok_or_else(|| "the checkout could not be opened to read its submodule rules".to_string())?;
    let repo = lease.repository();
    let unread = |error: git2::Error| format!("the submodule rules could not be read: {}", error.message());
    let recorded = recorded_gitmodules(repo).map_err(unread)?;
    if matches!(recorded, Recorded::InConflict) {
        return Ok(None);
    }
    let file = worktree.join(".gitmodules");
    let modules = match (file.symlink_metadata(), recorded) {
        // (Git warns, and goes on without)
        (Ok(found), _) if found.is_dir() => return Ok(None),
        (Err(error), Recorded::Index(id) | Recorded::Commit(id)) if crate::not_there::is_absent(&error) => {
            Modules::read_text(repo.find_blob(id).map_err(unread)?.content())
        }
        _ => Modules::read(&file),
    };
    let modules = modules.map_err(|error| error.to_string())?;
    if let Some(entry) = modules.entries.iter().find(|entry| entry.ignore_without_value) {
        return Err(format!("fatal: missing value for 'submodule.{}.ignore' in the file .gitmodules", entry.name));
    }
    Ok(Some(modules))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;
    use std::sync::atomic::Ordering;

    /// What a list costs more than its trees: nothing without a submodule among the changes, also with a rule, and one
    /// look at `.gitmodules` for all of them.
    #[test]
    fn the_rules_are_read_when_a_submodule_changes_and_once() {
        let test = "ignored_submodules::tests::the_rules_are_read_when_a_submodule_changes_and_once";
        crate::network_stage::in_own_process(test, || {
            let sandbox = common::Sandbox::new("ignored_submodules_read");
            let folder = &sandbox.init("repo");
            let git_says = |args: &[&str]| common::run(folder, args).trim().to_string();
            let commit = |text: &str, submodules: &[&str]| {
                std::fs::write(folder.join("a.txt"), text).unwrap();
                git_says(&["add", "a.txt"]);
                for path in submodules {
                    let entry = format!("160000,{},{path}", "1".repeat(40));
                    git_says(&["update-index", "--add", "--cacheinfo", &entry]);
                }
                git_says(&["commit", "--quiet", "-m", text]);
                git_says(&["rev-parse", "HEAD"])
            };
            commit("one", &[]);
            let (plain, three) = (commit("two", &[]), commit("three", &["s1", "s2", "s3"]));
            let git = Git::native(Vec::new());
            let location = git.open(folder).unwrap();
            // (declarations read, repositories opened)
            let cost = |id: &str| {
                git.commit_files(&location, id, None).unwrap();
                let before = (DECLARATIONS_READ.get(), git.engine().opened.load(Ordering::Relaxed));
                git.commit_files(&location, id, None).unwrap();
                (DECLARATIONS_READ.get() - before.0, git.engine().opened.load(Ordering::Relaxed) - before.1)
            };
            assert_eq!(cost(&plain), (0, 0));
            assert_eq!(cost(&three), (1, 0));
            assert_eq!(git.commit_files(&location, &three, None).unwrap().len(), 4);
            let rules: String =
                ["s1", "s2"].map(|path| format!("[submodule \"{path}\"]\n\tpath = {path}\n\tignore = all\n")).concat();
            std::fs::write(folder.join(".gitmodules"), rules).unwrap();
            for word in ["none", "all"] {
                git_says(&["config", "diff.ignoreSubmodules", word]);
                assert_eq!(cost(&plain), (0, 0), "{word}");
                assert_eq!(cost(&three), (1, 0), "{word}");
                let left = git.commit_files(&location, &three, None).unwrap().len();
                assert_eq!(left, if word == "all" { 1 } else { 2 }, "{word}");
            }
        });
    }
}
