//! `git submodule add [-b <branch>] -- <url> <path>` without a Git program. What Git leaves behind, and so what this
//! writes, in Git's order and with Git's words for what it refuses:
//!
//! 1. the address: `./` and `../` are resolved against the remote of the superproject, an absolute address (a rooted
//!    path, or one with a `:`) is kept, anything else is refused (`repo URL: 'x' must be absolute or begin with ./|../`);
//! 2. the path must not be in the index, must not be ignored, and its folder must be missing or empty (a folder that
//!    already holds a repository, which Git adopts, is refused by name: that is not done here yet);
//! 3. the repository is cloned into `.git/modules/<path>` (the path is the name), `core.worktree` and the `.git` file
//!    connect it, and the files of its default branch (or of `origin/<branch>`, as a branch that follows it) are written;
//! 4. `.gitmodules` gets `path`, `url` (as typed) and `branch`; `.git/config` gets `submodule.<name>.url` and then
//!    `.active = true`;
//! 5. `.gitmodules` and the gitlink are staged in one index transaction.
//!
//! A call that fails after it began takes back exactly what it made: the folders and files (`Created`), the
//! `.gitmodules` as it was (or no file), and the two settings it wrote.
use crate::Git;
use crate::cancel::Cancel;
use crate::model::RepositoryLocation;
use crate::native_ignore::IgnoreAnswer;
use crate::native_write::config::{ConfigScope, set_config};
use crate::native_write::config_text::ConfigEdit;
use crate::native_write::index_txn::IndexTxn;
use crate::process::git_error;
use crate::progress::Progress;
use crate::submodule_clone::{Created, Place, checked_git_dir};
use crate::submodule_config::{check_submodule_name, starts_with_dot_dot_slash, starts_with_dot_slash, unsupported};
use anyhow::Result;
use git2::Config;
use std::path::Path;

const GITLINK: u32 = 0o160000;

fn fatal(error: &git2::Error) -> anyhow::Error {
    git_error(format!("fatal: {}", error.message()), 128)
}

impl Git {
    /// The native `add_submodule`; the caller holds the write lock.
    pub(crate) fn native_add_submodule(
        &self,
        checkout: &RepositoryLocation,
        url: &str,
        relative: &str,
        branch: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<()> {
        cancel.check()?;
        let worktree = checkout
            .worktree_path
            .clone()
            .ok_or_else(|| git_error("fatal: this operation must be run in a work tree", 128))?;
        let repo = self.open_for_submodules(checkout)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        Self::refuse_active_pathspecs(&config)?;
        // 1. the address
        let realrepo = if starts_with_dot_dot_slash(url) || starts_with_dot_slash(url) {
            Self::resolve_relative(checkout, &repo, &config, url, None, &mut Vec::new())?
        } else if url.starts_with(['/', '\\']) || url.contains(':') {
            url.to_string()
        } else {
            return Err(git_error(format!("fatal: repo URL: '{url}' must be absolute or begin with ./|../"), 128));
        };
        // the name is the path
        let name = relative;
        if !check_submodule_name(name) {
            return Err(git_error(format!("fatal: '{name}' is not a valid submodule name"), 128));
        }
        // 2. the path: the index, the ignore rules, the folder
        {
            let index = repo.index().map_err(|error| fatal(&error))?;
            let below = format!("{relative}/");
            if let Some(entry) = index.get_path(Path::new(relative), 0) {
                let text = if entry.mode == GITLINK {
                    format!("fatal: '{relative}' already exists in the index")
                } else {
                    format!("fatal: '{relative}' already exists in the index and is not a submodule")
                };
                return Err(git_error(text, 128));
            }
            if index.iter().any(|entry| entry.path.starts_with(below.as_bytes())) {
                return Err(git_error(format!("fatal: '{relative}' already exists in the index"), 128));
            }
        }
        match self.paths_ignored(checkout, &[&format!("{relative}/")]).into_iter().next() {
            Some(IgnoreAnswer::Ignored) => {
                return Err(git_error(
                    format!(
                        "The following paths are ignored by one of your .gitignore files:\n{relative}\nhint: Use -f if \
                         you really want to add them.\nhint: Turn this message off by running\nhint: \"git config \
                         advice.addIgnoredFile false\""
                    ),
                    1,
                ));
            }
            Some(IgnoreAnswer::CannotTell(reason)) => {
                return Err(unsupported("add a submodule", format!("the ignore rules cannot be read here ({reason})")));
            }
            _ => {}
        }
        let folder = worktree.join(relative);
        if let Ok(metadata) = folder.symlink_metadata() {
            if folder.join(".git").symlink_metadata().is_ok() {
                return Err(unsupported(
                    "add a submodule",
                    format!("the folder '{relative}' already holds a repository, which Git would adopt"),
                ));
            }
            let empty = metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_none());
            if !empty {
                return Err(git_error(format!("fatal: '{relative}' already exists and is not a valid git repo"), 128));
            }
        }
        let gitdir = checked_git_dir(&checkout.common_directory, name)?;
        if gitdir.symlink_metadata().is_ok() {
            let remotes = Config::open(&gitdir.join("config"))
                .ok()
                .map(|config| {
                    let mut lines = Vec::new();
                    if let Ok(entries) = config.entries(Some(r"^remote\..*\.url$")) {
                        let mut entries = entries;
                        while let Some(Ok(entry)) = entries.next() {
                            let key = String::from_utf8_lossy(entry.name_bytes()).into_owned();
                            let remote = key.trim_start_matches("remote.").trim_end_matches(".url").to_string();
                            let address = if entry.has_value() { entry.value_bytes() } else { b"" };
                            lines.push(format!("  {remote}\t{}", String::from_utf8_lossy(address)));
                        }
                    }
                    lines
                })
                .unwrap_or_default();
            return Err(git_error(
                format!(
                    "fatal: A git directory for '{name}' is found locally with remote(s):\n{}\nIf you want to reuse this \
                     local git directory instead of cloning again from\n  {realrepo}\nuse the '--force' option. If the \
                     local git directory is not the correct repo\nor you are unsure what this means choose another name \
                     with the '--name' option.",
                    remotes.join("\n")
                ),
                128,
            ));
        }
        // what is written from here on can be taken back
        let modules_file = worktree.join(".gitmodules");
        let previous_modules = match std::fs::read(&modules_file) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(git_error(format!("fatal: could not read .gitmodules: {error}"), 128)),
        };
        let url_key = format!("submodule.{name}.url");
        let active_key = format!("submodule.{name}.active");
        // (`get_entry`: a value that is not UTF-8 is there too)
        let had_url = config.get_entry(&url_key).is_ok();
        let had_active = config.get_entry(&active_key).is_ok();
        let own_config = checkout.common_directory.join("config");
        let own_before = ConfigEdit::begin_file(&own_config, "add a submodule")?.text().to_string();
        let mut own_after = None;
        cancel.check()?;
        // 3. the repository and its files
        let mut created = Created::default();
        let place = Place { name, path: relative, url: &realrepo, recorded: None, branch };
        if let Err(error) = self.place_submodule(checkout, &place, progress, cancel, None, &mut created) {
            return Err(created.undo_after(error));
        }
        // 4 and 5
        let mut wrote_url = false;
        let mut wrote_active = false;
        let outcome = (|| -> Result<()> {
            cancel.check()?;
            let existed = modules_file.exists();
            if !existed {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&modules_file)
                    .map_err(|error| git_error(format!("fatal: could not create .gitmodules: {error}"), 128))?;
            }
            {
                let mut modules = Config::open(&modules_file).map_err(|error| fatal(&error))?;
                let section = |key: &str| format!("submodule.{name}.{key}");
                modules.set_str(&section("path"), relative).map_err(|error| fatal(&error))?;
                modules.set_str(&section("url"), url).map_err(|error| fatal(&error))?;
                if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
                    modules.set_str(&section("branch"), branch).map_err(|error| fatal(&error))?;
                }
            }
            set_config(self, Some(checkout), ConfigScope::Local, &url_key, Some(&realrepo))?;
            wrote_url = true;
            let written =
                || anyhow::Ok(Some(ConfigEdit::begin_file(&own_config, "add a submodule")?.text().to_string()));
            own_after = written()?;
            if !Self::is_active(&config, name) {
                set_config(self, Some(checkout), ConfigScope::Local, &active_key, Some("true"))?;
                wrote_active = true;
                own_after = written()?;
            }
            cancel.check()?;
            let mut txn = IndexTxn::begin(&worktree, "add a submodule")?;
            txn.stage(".gitmodules").map_err(|error| fatal(&error))?;
            txn.stage(relative).map_err(|error| fatal(&error))?;
            // a racy file is compared as `git add` reads it (a converted one keeps its size)
            crate::native_write::staging::smudge_racy_entries(&mut txn, self, "add a submodule")
                .map_err(|error| fatal(&error))?;
            txn.commit().map_err(|error| fatal(&error))
        })();
        match outcome {
            Ok(()) => Ok(()),
            Err(error) => {
                // back to what was there: the two settings, `.gitmodules`, and the folders and files this call made
                let mut left = Vec::new();
                // a test's chance to take `config.lock` before the undo
                let _ = crate::native_write::failpoint("submodule-add:undo");
                // the whole file, with a value that was replaced; when somebody has written it since, only what was new
                let whole = ConfigEdit::begin_file(&own_config, "add a submodule").and_then(|held| {
                    let ours = own_after.as_deref() == Some(held.text());
                    if ours { held.commit(&own_before).map(|()| true) } else { Ok(false) }
                });
                let whole = whole.unwrap_or(false);
                for (wrote, had, key) in [(wrote_active, had_active, &active_key), (wrote_url, had_url, &url_key)] {
                    if whole || !wrote {
                        continue;
                    }
                    if had {
                        left.push(format!(
                            "{key} in the repository's configuration has the value of the new submodule"
                        ));
                    } else if let Err(error) = set_config(self, Some(checkout), ConfigScope::Local, key, None) {
                        left.push(format!("{key} is still in the repository's configuration: {error:#}"));
                    }
                }
                let restored = match &previous_modules {
                    Some(bytes) => std::fs::write(&modules_file, bytes),
                    None => std::fs::remove_file(&modules_file),
                };
                if let Err(error) = restored
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    left.push(format!(".gitmodules could not be put back as it was: {error}"));
                }
                let error = created.undo_after(error);
                if left.is_empty() {
                    return Err(error);
                }
                Err(git_error(
                    format!(
                        "{error:#}\n\nThe submodule was not added, and this was left behind. Review it before \
                         retrying.\n\n{}",
                        left.join("\n")
                    ),
                    -1,
                ))
            }
        }
    }
}
