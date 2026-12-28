//! Where the folder of a linked worktree is, by the file `gitdir` of its registration (gitrepository-layout(5)). Git writes a
//! whole path there; with `worktree.useRelativePaths`, or by `git worktree add --relative-paths`, one that begins at the
//! registration. Everything here that reads the file asks this: a worktree with such a path is there like any other.
//! And what goes with a relative path when one is written: the way, and the extension.
//! (`tests/native_relative_worktrees.rs` holds it against Git.)

use crate::config_value::{Choose as _, Setting, shown};
use crate::errors::unsupported_error;
use crate::native_write::config_text::ConfigEdit;
use anyhow::Result;
use std::path::{Component, Path, PathBuf};

pub(crate) struct Place {
    /// The worktree's `.git` file.
    pub(crate) dot_git: PathBuf,
    /// Its folder in the words of Git: a whole path as it is written, a relative one with every link resolved.
    pub(crate) folder: PathBuf,
}

/// None: the file cannot be read or is empty, or what it names can be no path here.
pub(crate) fn of(registration: &Path) -> Option<Place> {
    recorded(registration, &crate::plain_file::read(&registration.join("gitdir")).ok()?)
}

/// [`of`], from what the file holds.
pub(crate) fn recorded(registration: &Path, text: &[u8]) -> Option<Place> {
    let line = text.trim_ascii_end();
    if line.is_empty() {
        return None;
    }
    let (named, is_dot_git) = line.strip_suffix(b"/.git").map_or((line, false), |folder| (folder, true));
    let named = crate::paths::from_bytes(named)?;
    let folder = if named.is_absolute() { named } else { as_shown(followed(registration, &named)) };
    Some(Place { dot_git: if is_dot_git { folder.join(".git") } else { folder.clone() }, folder })
}

/// Where `path` leads from the folder `from`, with every link resolved. What is not there goes by its name alone: `from` can
/// be a folder that is gone, and a `..` behind it leads to what held it.
pub(crate) fn followed(from: &Path, path: &Path) -> PathBuf {
    let whole = from.join(path);
    if let Ok(there) = std::fs::canonicalize(&whole) {
        return there;
    }
    let mut at = PathBuf::new();
    for part in whole.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(at.pop()),
            part => {
                at.push(part);
                at = std::fs::canonicalize(&at).unwrap_or(at);
            }
        }
    }
    at
}

/// The way from the folder `from` to `target`, both whole, without links and with `/`. None where there is none:
/// another drive, or another shared folder of a network.
pub(crate) fn way(from: &str, target: &str) -> Option<String> {
    let (from, target): (Vec<&str>, Vec<&str>) = (from.split('/').collect(), target.split('/').collect());
    let shared = from.iter().zip(&target).take_while(|(a, b)| a == b).count();
    // (`//server/folder` is one place, as `C:` and the first `/` are)
    let root = if target.starts_with(&["", ""]) { 4 } else { 1 };
    (shared >= root).then(|| [vec![".."; from.len() - shared], target[shared..].to_vec()].concat().join("/"))
}

/// The repository's own `config`, locked, and its text with `extensions.relativeWorktrees` on. Git has it there before
/// the first relative path, so that a Git before 2.48, which does not find such a worktree, does not open the
/// repository; and also when only whole paths lead to the worktree. None: it is on. Nothing takes it back when a later
/// step fails, as with Git: another program may have made a relative worktree by then.
///
/// The extension needs version 1 of the repository's format. There every other extension counts, too: one that had no
/// effect in version 0, and that Git does not know or libgit2 does not open, is refused. (Those of the list have one in
/// both versions, or none in either.)
pub(crate) fn extension(common: &Path, operation: &str) -> Result<Option<(ConfigEdit, String)>> {
    const VERSION: &str = "core.repositoryformatversion";
    const EXTENSION: &str = "extensions.relativeWorktrees";
    const KNOWN: [&[u8]; 3] = [b"extensions.noop", b"extensions.preciousobjects", b"extensions.worktreeconfig"];
    let missing = || -> Result<Vec<(&str, &str)>> {
        let unread = |error| unsupported_error(operation, format!("the configuration cannot be read ({error})"));
        // (the repository's own file: what counts for the extensions is in no other, but in one that it includes)
        let own = git2::Config::open(&common.join("config")).map_err(unread)?;
        let (mut version, mut is_on, mut unknown) = (None, None, None);
        let mut entries = own.entries(None).map_err(unread)?;
        while let Some(entry) = entries.next() {
            let entry = entry.map_err(unread)?;
            // (Git takes these two from no included file)
            match (entry.name_bytes(), entry.include_depth()) {
                (b"core.repositoryformatversion", 0) => version = Some(Setting::of(entry)),
                (b"extensions.relativeworktrees", 0) => is_on = Some(Setting::of(entry)),
                (name, _) if name.starts_with(b"extensions.") && !KNOWN.contains(&name) => unknown = Some(shown(name)),
                _ => {}
            }
        }
        let is_old = version.map(|version| version.number()).transpose().unsupported(operation)?.unwrap_or(0) < 1;
        if is_old && let Some(name) = unknown.or(is_on.as_ref().map(|on| on.name.clone())) {
            let why = format!(
                "worktree.useRelativePaths is on. It needs version 1 of the repository's format, and there {name} would count, \
                 which is not supported; nothing was changed"
            );
            return Err(unsupported_error(operation, why));
        }
        let is_on = is_on.map(|on| on.flag()).transpose().unsupported(operation)? == Some(true);
        Ok([(is_old, (VERSION, "1")), (!is_on, (EXTENSION, "true"))]
            .into_iter()
            .filter_map(|(is, set)| is.then_some(set))
            .collect())
    };
    if missing()?.is_empty() {
        return Ok(None);
    }
    let held = ConfigEdit::begin(common, operation)?;
    let settings = missing()?;
    let text = held.with(&settings)?;
    Ok((!settings.is_empty()).then_some((held, text)))
}

/// (one whose name is no text stays as the disk has it: a spelling of it would be another folder)
fn as_shown(path: PathBuf) -> PathBuf {
    if path.to_str().is_none() { path } else { crate::native_worktrees::real_text(&path).into() }
}

#[cfg(test)]
mod tests {
    use super::way;

    #[test]
    fn a_way_goes_through_what_both_have_and_there_is_none_to_another_drive() {
        for (from, target, wanted) in [
            ("/m/.git/worktrees/t", "/t/.git", Some("../../../../t/.git")),
            ("/m/.git/worktrees/t", "/m/in/t/.git", Some("../../../in/t/.git")),
            ("/m/in/t", "/m/.git/worktrees/t", Some("../../.git/worktrees/t")),
            ("/a/b", "/ab/c", Some("../../ab/c")),
            ("C:/m/.git", "C:/t", Some("../../t")),
            ("C:/m/.git", "D:/m/t", None),
            ("//one/a/m", "//one/a/t", Some("../t")),
            ("//one/a/m", "//one/b/t", None),
            ("//one/a/m", "//two/a/t", None),
            ("C:/m", "//one/a/t", None),
            ("//one/a/m", "C:/t", None),
        ] {
            assert_eq!(way(from, target).as_deref(), wanted, "{from} to {target}");
        }
    }
}
