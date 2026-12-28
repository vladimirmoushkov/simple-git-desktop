//! The template folder: what a new repository gets from a folder of the person's (`GIT_TEMPLATE_DIR`, `init.templateDir`).
//!
//! Without one the engine uses the template it has built in, never that of a Git installed on this computer. The rules are
//! from runs of Git 2.56.1 and are shown by tests/native_template.rs: what is there already stays, names that begin with a
//! dot are left out, folders without files are made, links are copied as links, and what is neither file, folder nor link is
//! passed over. A mode is this computer's usual one or that of `core.sharedRepository`; of the template's only the execute
//! bits count, each of the three. What cannot be read ends the operation.

use super::sharing;
use crate::Git;
use crate::config_value;
use crate::process::git_error;
use anyhow::Result;
use git2::{Config, RepositoryInitOptions};
use std::fs::{File, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Where the files of a new repository come from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Template {
    BuiltIn,
    /// The person's folder; `None` for the empty name, which asks for no files.
    Own(Option<PathBuf>),
}

impl Template {
    /// The one that the environment or a setting names. (libgit2 reads the setting itself, but knows no `~/` in it.) A path
    /// that is not absolute begins at `folder`, the new repository's own.
    pub(crate) fn chosen(git: &Git, folder: &Path) -> Result<Self> {
        let named = match git.variable_os("GIT_TEMPLATE_DIR") {
            Some(named) => PathBuf::from(named),
            None => {
                let config = Config::open_default().map_err(|e| super::fatal(&e))?;
                let text = crate::config_value::text(&config, "init.templateDir")
                    .map_err(|odd| odd.unsupported("create a repository"))?;
                let Some(text) = text else { return Ok(Self::BuiltIn) };
                match text.strip_prefix("~/").map(|below| (below, crate::network_conn::home_directory(git))) {
                    Some((below, Some(home))) => home.join(below),
                    _ => PathBuf::from(text),
                }
            }
        };
        Ok(Self::Own((!named.as_os_str().is_empty()).then(|| folder.join(named))))
    }

    /// Before libgit2 makes the repository `git_dir`: copies the files, and has `options` say who brings them.
    pub(crate) fn prepare(&self, git_dir: &Path, options: &mut RepositoryInitOptions) -> Result<()> {
        match self {
            Self::BuiltIn => drop(options.external_template(false)),
            Self::Own(_) => {
                // (a template without a name: libgit2 adds no file of its own)
                options.external_template(true).template_path(Path::new("")).map_err(|e| super::fatal(&e))?;
                self.add_to(git_dir)?;
            }
        }
        Ok(())
    }

    /// Copies what `git_dir` does not have yet. A folder that is not there, or that cannot be looked into, brings nothing.
    pub(crate) fn add_to(&self, git_dir: &Path) -> Result<()> {
        let Self::Own(Some(folder)) = self else { return Ok(()) };
        if !folder.is_dir() || std::fs::read_dir(folder).is_err() || is_of_a_later_format(folder)? {
            return Ok(());
        }
        std::fs::create_dir_all(git_dir).map_err(|error| failed("make", git_dir, &error))?;
        copy_folder(folder, git_dir)
    }
}

/// The template's own `config` asks for a format that is not known. One that cannot be read is an error, as with Git.
fn is_of_a_later_format(folder: &Path) -> Result<bool> {
    let file = folder.join("config");
    let config = match Config::open(&file) {
        Ok(config) => config,
        Err(_) if !file.exists() => return Ok(false),
        Err(error) => return Err(unusable(&file, &format!("fatal: {}", error.message()))),
    };
    let format = config_value::setting(&config, "core.repositoryformatversion")
        .and_then(|found| found.map(|found| found.number()).transpose())
        .map_err(|wrong| unusable(&file, &wrong.to_string()))?;
    Ok(format.is_some_and(|format| format > 1))
}

fn unusable(file: &Path, why: &str) -> anyhow::Error {
    git_error(format!("{why} in the template folder's '{}'", file.display()), 128)
}

fn failed(what: &str, path: &Path, error: &io::Error) -> anyhow::Error {
    git_error(format!("fatal: cannot {what} '{}', from the template folder: {error}", path.display()), 128)
}

fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    let mut left = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((from, to)) = left.pop() {
        copy_one_folder(&from, &to, &mut left)?;
    }
    Ok(())
}

/// Copies the files, and tells the folders.
fn copy_one_folder(from: &Path, to: &Path, folders: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let unread = |error: io::Error| failed("read", from, &error);
    for entry in std::fs::read_dir(from).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let what = entry.metadata().map_err(|error| failed("read", &source, &error))?;
        let there = match target.symlink_metadata() {
            Ok(there) => Some(there),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(failed("look at", &target, &error)),
        };
        if what.is_dir() {
            if there.is_none() {
                std::fs::create_dir(&target)
                    .and_then(|()| sharing::folder(&target))
                    .map_err(|error| failed("make", &target, &error))?;
            }
            folders.push((source, target));
        } else if there.is_some() {
        } else if what.is_symlink() {
            copy_link(&source, &target).map_err(|error| failed("copy the link", &source, &error))?;
        } else if what.is_file() {
            let read = File::open(&source).map_err(|error| failed("read", &source, &error))?;
            copy_file(read, &what, &target).map_err(|error| failed("copy to", &target, &error))?;
        }
    }
    Ok(())
}

fn copy_file(mut from: File, what: &Metadata, target: &Path) -> io::Result<()> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(if what.permissions().mode() & 0o111 != 0 { 0o777 } else { 0o666 });
    }
    #[cfg(not(unix))]
    let _ = what;
    let mut new = options.open(target)?;
    sharing::file(&new, target)?;
    io::copy(&mut from, &mut new)?;
    crate::written::close(new, target)
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = std::fs::read_link(from)?;
    if from.is_dir() {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}
