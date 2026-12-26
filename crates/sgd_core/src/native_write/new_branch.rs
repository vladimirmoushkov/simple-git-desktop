//! What a new branch follows: `branch.autoSetupMerge` and `branch.autoSetupRebase`, for every place that makes a branch.
//!
//! Known from runs, `artifacts/nogit/design/auto-setup-merge-behaviour.md` (the ids a10, s13, u5 … are its lines), compared in
//! `tests/native_tracking_behaviour.rs`. The words of the settings are taken apart into the questions they answer ([`Wishes`]),
//! and [`decide`] is a pure function of those and of what is known about the starting point. Everything is decided before
//! anything is made, so an unclear upstream is a refusal without a branch left behind.

use super::remote_rules::{Mapped, sources_of};
use crate::config_value::{Choose, Setting, all, any_of};
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::Config;

/// The settings `branch.<name>.*` to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Follows {
    /// `.` is this repository.
    pub remote: String,
    /// One, or as many as an inherited upstream has.
    pub merges: Vec<String>,
    pub rebase: bool,
}

/// What the settings ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wishes {
    /// Follow the remote's branch that the starting point is a copy of.
    copies: bool,
    /// ... only when it has the name of the new one.
    same_name: bool,
    /// Follow the starting point itself when it is a local branch.
    locals: bool,
    /// Follow what the starting point follows.
    inherit: bool,
    /// Rebase onto a remote's branch, and onto a local one.
    rebase: [bool; 2],
}

const MERGE: &str = "branch.autoSetupMerge";
const REBASE: &str = "branch.autoSetupRebase";

impl Wishes {
    /// Every value has to be a word Git knows, also one that a later value replaces.
    fn read(config: &Config, operation: &str) -> Result<Wishes> {
        let off = Wishes { copies: false, same_name: false, locals: false, inherit: false, rebase: [false; 2] };
        let on = Wishes { copies: true, ..off };
        let (mut wishes, mut rebase) = (on, off.rebase);
        for setting in any_of(config, &[MERGE, REBASE]).unsupported(operation)? {
            if setting.name == REBASE {
                rebase = match setting.bytes().unsupported(operation)? {
                    b"never" => [false, false],
                    b"remote" => [true, false],
                    b"local" => [false, true],
                    b"always" => [true, true],
                    word => {
                        let word = String::from_utf8_lossy(word).escape_debug().to_string();
                        let said = format!("fatal: malformed value '{word}' for '{REBASE}'; nothing was changed");
                        return Err(git_error(said, 128));
                    }
                };
                continue;
            }
            wishes = match setting.value.as_deref() {
                Some(b"always") => Wishes { locals: true, ..on },
                Some(b"simple") => Wishes { same_name: true, ..on },
                Some(b"inherit") => Wishes { inherit: true, ..off },
                _ if setting.flag().unsupported(operation)? => on,
                _ => off,
            };
        }
        Ok(Wishes { rebase, ..wishes })
    }
}

/// What is known about the reference a branch starts from.
#[derive(Debug, Default)]
struct Origin<'a> {
    reference: &'a str,
    /// The remote's branch it is a copy of.
    copy_of: Option<Follows>,
    /// What it follows itself.
    follows: Option<Follows>,
}

fn decide(wishes: Wishes, new: &str, origin: Origin<'_>) -> Option<Follows> {
    let [onto_remote, onto_local] = wishes.rebase;
    if let Some(copy) = origin.copy_of.filter(|_| wishes.copies) {
        let fits = !wishes.same_name || copy.merges[0].strip_prefix("refs/heads/") == Some(new);
        return fits.then_some(Follows { rebase: onto_remote, ..copy });
    }
    if wishes.inherit {
        // (an inherited upstream counts as a remote's, also when it is `.`)
        return origin.follows.map(|follows| Follows { rebase: onto_remote, ..follows });
    }
    let local = wishes.locals && origin.reference.starts_with("refs/heads/");
    local.then(|| Follows { remote: ".".into(), merges: vec![origin.reference.into()], rebase: onto_local })
}

/// What the new branch `new` is to follow. `start` is the full name of the reference it starts from, with HEAD already
/// replaced by the branch that is checked out; None for a commit, however it was written.
pub(crate) fn follows(
    config: &Config,
    ids: Format,
    new: &str,
    start: Option<&str>,
    operation: &str,
) -> Result<Option<Follows>> {
    let wishes = Wishes::read(config, operation)?;
    let Some(reference) = start else { return Ok(None) };
    let mut origin = Origin { reference, ..Origin::default() };
    if wishes.copies {
        origin.copy_of = copied_branch(sources_of(config, ids, reference, operation)?, reference, operation)?;
    }
    if wishes.inherit
        && let Some(branch) = reference.strip_prefix("refs/heads/")
    {
        origin.follows = followed_by(config, branch, operation)?;
    }
    let follows = decide(wishes, new, origin);
    if wishes.copies && follows.as_ref().is_some_and(|follows| follows.merges.iter().any(String::is_empty)) {
        // (Git writes an empty `merge`, which names nothing: a8)
        let why = format!(
            "the remote's fetch setting for {reference} names no branch of the remote (':{reference}'); nothing was changed"
        );
        return Err(unsupported_error(operation, why));
    }
    if follows.as_ref().is_some_and(|follows| follows.rebase && follows.merges.len() > 1) {
        // (Git's words; it leaves a branch behind)
        let said = "fatal: cannot inherit upstream tracking configuration of multiple refs when rebasing is requested";
        return Err(git_error(said, 128));
    }
    Ok(follows)
}

/// The one remote's branch that is stored in `reference`. Two remotes that write it are refused here, before anything is made;
/// Git makes the branch and then says the same (u1, m5).
fn copied_branch(sources: Vec<Mapped>, reference: &str, operation: &str) -> Result<Option<Follows>> {
    match sources.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(Follows {
            remote: one.remote_name(operation)?,
            merges: vec![one.reference_name(operation)?],
            rebase: false,
        })),
        _ => Err(unsupported_error(
            operation,
            format!(
                "more than one remote's fetch rules map {reference}, so what the new branch follows is not clear; nothing was changed"
            ),
        )),
    }
}

fn followed_by(config: &Config, branch: &str, operation: &str) -> Result<Option<Follows>> {
    let read = |key: &str| all(config, &format!("branch.{branch}.{key}")).unsupported(operation);
    let (remotes, merges) = (read("remote")?, read("merge")?);
    let Some(remote) = remotes.last().filter(|_| !merges.is_empty()) else { return Ok(None) };
    let text = |setting: &Setting| setting.text().map(String::from).unsupported(operation);
    Ok(Some(Follows { remote: text(remote)?, merges: merges.iter().map(text).collect::<Result<_>>()?, rebase: false }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(remote: &str, merge: &str, rebase: bool) -> Option<Follows> {
        Some(Follows { remote: remote.into(), merges: vec![merge.into()], rebase })
    }

    struct Settings(std::path::PathBuf);

    impl Drop for Settings {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn config(text: &str) -> (Settings, Config) {
        let file = std::env::temp_dir().join(format!("simplegit-new-branch-{}", crate::revisions::unique_name()));
        std::fs::write(&file, text).unwrap();
        let config = Config::open(&file).unwrap();
        (Settings(file), config)
    }

    /// Run with Git 2.56.1: `git branch new local`, `git switch -c new` in a mirror, `git branch new v1` beside a rule for tags.
    #[test]
    fn what_no_twin_has() {
        let two = "[remote \"two\"]\n\tfetch = +refs/heads/*:refs/heads/*\n";
        let local = "[branch \"local\"]\n\tremote = .\n\tmerge = refs/heads/main\n";
        for (text, start, wanted) in [
            (two.to_string(), "refs/heads/main", follow("two", "refs/heads/main", false)),
            (format!("{two}\tfetch = ^refs/heads/main\n"), "refs/heads/main", None),
            (
                format!("{two}\tfetch = ^refs/heads/main\n[branch]\n\tautoSetupMerge = always\n"),
                "refs/heads/main",
                follow(".", "refs/heads/main", false),
            ),
            ("[remote \"two\"]\n\tfetch = refs/tags/*:refs/tags/*\n".into(), "refs/tags/v1", {
                follow("two", "refs/tags/v1", false)
            }),
            (
                format!("{local}[branch]\n\tautoSetupMerge = inherit\n\tautoSetupRebase = remote\n"),
                "refs/heads/local",
                follow(".", "refs/heads/main", true),
            ),
            (
                format!("{local}[branch]\n\tautoSetupMerge = inherit\n\tautoSetupRebase = local\n"),
                "refs/heads/local",
                follow(".", "refs/heads/main", false),
            ),
        ] {
            let (_file, config) = config(&text);
            assert_eq!(follows(&config, Format::Sha1, "new", Some(start), "test").unwrap(), wanted, "{text}");
        }
    }

    #[test]
    fn a_word_that_a_later_one_replaces_is_read_too() {
        let (_file, config) = config("[branch]\n\tautoSetupMerge = perhaps\n\tautoSetupMerge = true\n");
        let error = follows(&config, Format::Sha1, "new", None, "test").unwrap_err();
        assert!(error.to_string().contains("bad boolean config value 'perhaps'"), "{error}");
    }

    #[test]
    fn several_inherited_branches_are_copied_and_not_rebased_onto() {
        let text = "[branch]\n\tautoSetupMerge = inherit\n[branch \"local\"]\n\tremote = two\n\tmerge = refs/heads/a\n\tmerge = refs/heads/b\n";
        let (_file, config) = config(text);
        let copied = follows(&config, Format::Sha1, "new", Some("refs/heads/local"), "test").unwrap().unwrap();
        assert_eq!(copied.merges, ["refs/heads/a", "refs/heads/b"]);
        let (_file, config) = self::config(&format!("{text}[branch]\n\tautoSetupRebase = always\n"));
        let error = follows(&config, Format::Sha1, "new", Some("refs/heads/local"), "test").unwrap_err();
        assert!(error.to_string().contains("multiple refs when rebasing"), "{error}");
    }
}
