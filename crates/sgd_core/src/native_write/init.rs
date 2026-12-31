//! `git init --initial-branch=main -- <path>`: a new repository in `path`, then its location.
//!
//! libgit2 lays out the repository (HEAD, config with `core.*` probed for this file system, the object and ref
//! folders, `description`, `info/exclude`) from its own built-in template unless a template folder is configured
//! (`template.rs`). Git's sample hooks are not created.
//! The `reference-transaction` hook of the person's configuration or of the template is told of HEAD, as by Git; one that
//! refuses takes the repository back (Git leaves it half made). A path
//! that is already a repository only gets what it lacks of a configured template folder (Git's "Reinitialized"). A new one has SHA-1 object names and its
//! references in files: where the environment or a setting asks Git for others, none is made, by name. A failure removes only what this call
//! created: the folder when it did not exist and is empty, `.git` when it did not exist before; nothing else is ever
//! deleted.

use super::template::Template;
use crate::Git;
use crate::config_value::{self, Choose};
use crate::errors::{git_error, unsupported_error};
use crate::model::RepositoryLocation;
use crate::paths::full_path;
use anyhow::Result;
use git2::{AtWork, Config, ErrorCode, Repository, RepositoryInitOptions};
use std::path::Path;

/// Creates (or reopens) the repository at `directory` with `initial_branch` as its first branch.
pub fn init(git: &Git, directory: &Path, initial_branch: &str) -> Result<RepositoryLocation> {
    init_with(git, directory, initial_branch, &mut |_| Ok(()))
}

/// `init` with a step run once the repository exists and before it is opened. For tests only: a step that fails
/// proves that everything the call made is removed (the tests live in `tests/native_local_writes/init.rs`, a process
/// of their own: the engine's configuration paths are process-wide, and a unit test that sets them would change what
/// the other unit tests of this crate see).
#[doc(hidden)]
pub fn init_with_step(
    git: &Git,
    directory: &Path,
    initial_branch: &str,
    after_create: &mut dyn FnMut(&Path) -> Result<()>,
) -> Result<RepositoryLocation> {
    init_with(git, directory, initial_branch, after_create)
}

/// Makes the repository of `folder`. Git makes one wherever it is, and asks for an entry in `safe.directory` when it is opened
/// the next time; so while the second value lives this one is opened without. (None: a template brought what looks like a whole
/// repository. That is not taken for a new one.)
pub(crate) fn make(
    folder: &Path,
    options: &RepositoryInitOptions,
) -> std::result::Result<(Repository, Option<AtWork>), git2::Error> {
    match AtWork::init(folder, options) {
        Ok((repo, at_work)) => Ok((repo, Some(at_work))),
        Err(error) if error.code() == ErrorCode::Exists => Ok((Repository::init_opts(folder, options)?, None)),
        Err(error) => Err(error),
    }
}

/// The folders of `path` (the deepest first) that do not exist yet, so a failure removes exactly those and no more.
fn missing_folders(path: &Path) -> Vec<std::path::PathBuf> {
    let mut missing = Vec::new();
    let mut at = Some(path);
    while let Some(folder) = at {
        if folder.exists() || folder.as_os_str().is_empty() {
            break;
        }
        missing.push(folder.to_path_buf());
        at = folder.parent();
    }
    missing
}

/// What the repository is that [`check_formats`] is asked about.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Made {
    /// It exists: only a variable that names no format stops Git.
    Already,
    New,
    /// Its object format is the one of the source, whatever the settings say.
    ByClone,
}

/// The name that Git 2.98.0 has for `GIT_DEFAULT_REF_FORMAT`, which it still follows.
const NEWER_VARIABLE: &str = "GIT_DEFAULT_REF_STORAGE_FORMAT";

/// Refuses where Git would give a new repository another format than the ones made here: `GIT_DEFAULT_HASH` before
/// `init.defaultObjectFormat`, `GIT_DEFAULT_REF_FORMAT` before `init.defaultRefFormat` before `feature.experimental`. Git
/// stops at a variable that names no format and passes over such a setting. `op` is the operation in a refusal.
///
/// The names of Git 2.98.0 for the references count beside the older ones, which are all that Git 2.56.1 knows. Where the two
/// disagree, those two versions make different repositories, and none is made here.
pub(crate) fn check_formats(git: &Git, op: &str, made: Made) -> Result<()> {
    let refuse = |what: &str| unsupported_error(op, format!("{what}; no repository was created"));
    // (one that exists is asked for its own format when it is opened)
    if made != Made::Already
        && let Some(reason) = git.config_context().other_references(false)
    {
        return Err(refuse(&reason));
    }
    type Names = &'static [&'static str];
    let formats: [(Names, Names, &str, [&str; 2], &str); 2] = [
        (
            &["GIT_DEFAULT_HASH"],
            // id-lint: the name of a setting
            &["init.defaultObjectFormat"],
            "hash algorithm",
            ["sha1", "sha256"],
            "SHA-256 object names",
        ),
        (
            &[NEWER_VARIABLE, "GIT_DEFAULT_REF_FORMAT"],
            &["init.defaultRefStorageFormat", "init.defaultRefFormat"],
            "ref storage format",
            ["files", "reftable"],
            "the reftable format",
        ),
    ];
    let config = Config::open_default().map_err(|e| super::fatal(&e))?;
    for (variables, settings, kind, [usual, other], asked) in formats {
        let is_references = usual == "files";
        let counts = made == Made::New || (made == Made::ByClone && is_references);
        let mut is_told = false;
        for variable in variables {
            // (Git 2.98.0 does not look at its newer name where a repository is already)
            let value = git.variable_os(variable).filter(|_| *variable != NEWER_VARIABLE || made != Made::Already);
            let Some(value) = value else { continue };
            if value != usual && value != other {
                let by =
                    if *variable == NEWER_VARIABLE { format!(" specified via {variable}:") } else { String::new() };
                return Err(git_error(format!("fatal: unknown {kind}{by} '{}'", value.to_string_lossy()), 128));
            }
            if value == other && counts {
                return Err(refuse(&format!("{variable} asks for {asked}, which cannot be created yet")));
            }
            is_told = true;
        }
        if is_told || made == Made::Already {
            continue;
        }
        let mut is_usual = false;
        for setting in settings {
            let value = config_value::text(&config, setting).unsupported(op)?.unwrap_or_default();
            if value == other && counts {
                return Err(refuse(&format!("{setting} asks for {asked}, which cannot be created yet")));
            }
            is_usual |= value == usual;
        }
        if is_references && !is_usual {
            // (Git does not turn the reftable off again at a later line that says no)
            for entry in config_value::all(&config, "feature.experimental").unsupported(op)? {
                if entry.flag().unsupported(op)? {
                    return Err(refuse(&format!("feature.experimental asks for {asked}, which cannot be created yet")));
                }
            }
        }
    }
    Ok(())
}

/// `init`, with `after_create` run once the repository exists and before it is opened: a step that can fail, so the
/// cleanup of everything the call made is exercised by a test (any error after the creation takes the same road).
fn init_with(
    git: &Git,
    directory: &Path,
    initial_branch: &str,
    after_create: &mut dyn FnMut(&Path) -> Result<()>,
) -> Result<RepositoryLocation> {
    let path = full_path(directory);
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error("create a repository", reason.reason().to_string()));
    }
    if initial_branch.starts_with('-') || !git2::Branch::name_is_valid(initial_branch).unwrap_or(false) {
        return Err(git_error(format!("fatal: invalid initial branch name: '{initial_branch}'"), 128));
    }
    if path.is_file() {
        return Err(git_error(format!("fatal: cannot mkdir {}: File exists", path.display()), 128));
    }
    let existing = path.join(".git").exists();
    check_formats(git, "create a repository", if existing { Made::Already } else { Made::New })?;
    let made_folders = missing_folders(&path);
    let _sharing = super::sharing::enter();
    let _patience = crate::held_file::patience();
    let mut new = None;
    let result = (|| -> Result<RepositoryLocation> {
        std::fs::create_dir_all(&path)
            .map_err(|e| git_error(format!("fatal: cannot mkdir {}: {e}", path.display()), 128))?;
        if !existing {
            let mut options = RepositoryInitOptions::new();
            options.no_reinit(false).mkdir(false).mkpath(false);
            Template::chosen(git, &path)?.prepare(&path.join(".git"), &mut options)?;
            // (the template's own HEAD stays)
            if path.join(".git").join("HEAD").symlink_metadata().is_err() {
                options.initial_head(initial_branch).map_err(|e| super::fatal(&e))?;
            }
            // (where a test holds a file)
            let _ = super::failpoint("init:repository");
            let made;
            (made, new) = make(&path, &options).map_err(|e| super::fatal(&e))?;
            super::sharing::new_repository(made.path(), "create a repository")?;
            drop(made);
            super::first_hooks::after_init(git, &path, &crate::Cancel::new())?;
        } else if let Ok(there) = super::open_resolved(&path) {
            // (one that is refused gets nothing from the template either)
            git.open(&path)?;
            let (template, common) = (Template::chosen(git, &path)?, there.commondir());
            if matches!(template, Template::Own(Some(_))) {
                super::sharing::take(&there.config().map_err(|e| super::fatal(&e))?, "create a repository", &[common])?;
                template.add_to(common)?;
            }
        }
        after_create(&path)?;
        git.open(&path)
    })()
    .map_err(|error| crate::held_file::told_new(&path.join(".git"), error));
    if let Err(error) = &result
        && !existing
    {
        // Only what this call made, and only while it is still empty (`remove_dir` refuses anything else).
        let git_folder = path.join(".git");
        crate::network::remove_clone(&git_folder);
        if git_folder.symlink_metadata().is_ok() {
            return Err(git_error(format!("{error:#} Could not remove {}.", git_folder.display()), 128));
        }
        for folder in &made_folders {
            if std::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
    drop(new);
    result
}
