//! A partial clone (`git clone --filter=…`) does not have every file, or every folder, of its history. Git downloads what it needs
//! at the moment it needs it; the engine doesn't yet. An action that ends for that reason says so in one sentence, and what
//! helps, whoever found that the object is missing. In a repository without a remote that would give it, the words stay as they
//! are: there a missing object is damage.

use crate::config_value::{self, Read};
use crate::errors::{GitError, Unsupported, unsupported_error};
use crate::model::RepositoryLocation;
use crate::network_pull::STAYS;
use crate::write_guard::WriteKind;
use git2::Config;

/// What the check before a move says of an object that is nowhere.
pub(crate) const NOT_HERE: &str = "an object the move needs is not in the repository";
/// How libgit2's words for one begin, and Git's for a file of the index when a folder with it is written.
const BARE: [&str; 3] = ["object not found - ", "the git_object of id '", "invalid object "];

/// The writes that have changed nothing when they end with these words alone. The words don't say whether they come from a
/// read before the first change or after it, so this is a list, and tests/native_missing_object.rs holds it: there each write
/// lacks each object in turn. Every other write says only what is missing.
const UNCHANGED: &[WriteKind] = &[
    WriteKind::Unstage,
    WriteKind::Commit,
    WriteKind::UndoCommit,
    WriteKind::Squash,
    WriteKind::Switch,
    WriteKind::Merge,
    WriteKind::CherryPick,
    WriteKind::ContinueCherryPick,
    WriteKind::SkipCherryPick,
    WriteKind::AbortCherryPick,
    WriteKind::AbortMerge,
    WriteKind::Stash,
    WriteKind::ApplyStash,
    WriteKind::AddWorktree,
    WriteKind::RemoveWorktree,
];

/// Their names, for that test.
#[doc(hidden)]
pub fn unchanged_for_tests() -> Vec<&'static str> {
    UNCHANGED.iter().map(|write| write.name()).collect()
}

/// Whether `remote` is the one a partial clone gets its missing objects from: the clone wrote
/// `remote.<name>.promisor` and `partialCloneFilter`, an old one `extensions.partialClone`. As with Git, each of them
/// is enough.
pub(crate) fn is_promisor(config: &Config, remote: &str) -> Read<bool> {
    let named = config_value::bytes(config, "extensions.partialclone")?;
    Ok(config_value::flag(config, &format!("remote.{remote}.promisor"))?.unwrap_or(false)
        || config_value::bytes(config, &format!("remote.{remote}.partialclonefilter"))?.is_some()
        || named.is_some_and(|name| name == remote.as_bytes()))
}

/// The first such remote, whatever its settings say otherwise. None too when they can't be read.
fn promisor(config: &Config) -> Option<String> {
    let mut names: Vec<Vec<u8>> = config_value::bytes(config, "extensions.partialclone").ok()?.into_iter().collect();
    for (name, key, _) in config_value::settings_below(config, "remote").ok()? {
        if ["promisor", "partialclonefilter"].iter().any(|known| key.eq_ignore_ascii_case(known.as_bytes())) {
            names.push(name);
        }
    }
    let mut names = names.into_iter().filter_map(|name| String::from_utf8(name).ok());
    names.find(|name| is_promisor(config, name).unwrap_or(false))
}

/// The error of a write, also one that a pick of several commits tells as a stop.
pub(crate) fn told(location: &RepositoryLocation, write: WriteKind, error: anyhow::Error) -> anyhow::Error {
    use WriteKind::*;
    // (these work in another repository, whose object it can be)
    let is_in_a_submodule =
        matches!(write, InitializeSubmodules | CheckOutRecordedSubmodules | CheckOutLatestSubmodule | AddSubmodule);
    // (every other kind has something to say of its own, such as what was changed before it)
    if is_in_a_submodule || !(error.is::<Unsupported>() || error.is::<GitError>() || error.is::<git2::Error>()) {
        return error;
    }
    let said = format!("{error:#}");
    // Words that say more stay: what is left of a change is in them. A worktree of which no file was written is taken back.
    let is_promised = said.to_lowercase().contains("nothing was changed")
        || write == AddWorktree && said.ends_with("no file was written");
    let is_bare = is_bare(&said);
    let unchanged = if said.contains(STAYS) {
        ". The remote's commits were fetched, and your files and your branch are unchanged"
    } else if is_promised || is_bare && UNCHANGED.contains(&write) {
        ". Nothing was changed"
    } else if is_bare {
        ""
    } else {
        return error;
    };
    in_one_sentence(location, write.name(), &said, unchanged, error)
}

/// The error of a read. `what`: in words that a person reads ("the files of a commit").
pub(crate) fn told_read(location: &RepositoryLocation, what: &str, error: anyhow::Error) -> anyhow::Error {
    let said = format!("{error:#}");
    in_one_sentence(location, &format!("read {what}"), &said, "", error)
}

fn is_bare(said: &str) -> bool {
    let said = said.strip_prefix("fatal: ").unwrap_or(said);
    BARE.iter().any(|words| said.starts_with(words))
}

fn in_one_sentence(
    location: &RepositoryLocation,
    action: &str,
    said: &str,
    unchanged: &str,
    error: anyhow::Error,
) -> anyhow::Error {
    if !said.contains(NOT_HERE) && !BARE.iter().any(|words| said.contains(words)) {
        return error;
    }
    let config = git2::Repository::open(&location.git_directory).and_then(|repo| repo.config());
    let Some(remote) = config.ok().and_then(|config| promisor(&config)) else { return error };
    let action = error.downcast_ref::<Unsupported>().map_or(action, |declined| declined.operation.as_str());
    let is_plain = |name: &str| {
        !name.starts_with('-') && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
    };
    let remote = if is_plain(&remote) { format!(" {remote}") } else { String::new() };
    unsupported_error(
        action,
        format!(
            "this repository is a partial clone, and a file or folder that this needs was not downloaded yet{unchanged}. In a \
             terminal, `git fetch --refetch --no-filter{remote}` downloads everything"
        ),
    )
}
