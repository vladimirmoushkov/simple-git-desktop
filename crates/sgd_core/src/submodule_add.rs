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
use crate::config_value::shown_address;
use crate::model::RepositoryLocation;
use crate::native_ignore::IgnoreAnswer;
use crate::native_write::config_text::{ConfigEdit, changed_in_sections, restore_sections, section_value};
use crate::native_write::index_txn::IndexTxn;
use crate::process::git_error;
use crate::progress::Progress;
use crate::submodule_clone::{Created, Place, checked_git_dir};
use crate::submodule_config::{check_submodule_name, starts_with_dot_dot_slash, starts_with_dot_slash, unsupported};
use anyhow::Result;
use git2::Config;
use std::path::{Path, PathBuf};

const OP: &str = "add a submodule";
const GITLINK: u32 = 0o160000;

fn fatal(error: &git2::Error) -> anyhow::Error {
    git_error(format!("fatal: {}", error.message()), 128)
}

/// A configuration file this call changed: what one edit, under one lock, found and left.
struct Written {
    file: PathBuf,
    /// None: there was no file.
    before: Option<String>,
    after: String,
}

impl Written {
    /// Sets what `settings` answers; it is asked with the lock held.
    fn write<'a>(file: &Path, settings: impl FnOnce(&str) -> Result<Vec<(&'a str, &'a str)>>) -> Result<Written> {
        let held = ConfigEdit::begin_file(file, OP)?;
        let before = held.exists().then(|| held.text().to_string());
        let after = held.with(&settings(held.text())?)?;
        held.commit(&after)?;
        Ok(Written { file: file.to_path_buf(), before, after })
    }

    /// The file as it was, when it still is what this call left. Otherwise somebody else has written it: it stays, and is
    /// named.
    fn take_back_whole(&self) -> Option<String> {
        let shown = self.file.file_name().unwrap_or_default().display().to_string();
        let held = match ConfigEdit::begin_file(&self.file, OP) {
            Ok(held) => held,
            Err(error) => return Some(format!("{shown} still has the new submodule: {error:#}")),
        };
        if held.text() != self.after {
            return held.exists().then(|| {
                format!(
                    "{shown} was changed by another program meanwhile and was left as it is, with the new submodule"
                )
            });
        }
        let done = match &self.before {
            Some(before) => held.commit(before),
            None => held.remove(),
        };
        done.err().map(|error| format!("{shown} could not be put back as it was: {error:#}"))
    }

    /// The file as it was, when it still is what this call left. Otherwise only the settings of `submodule.<name>` that
    /// still have the values of this call go, or become again what they were; what is left is named.
    fn take_back_settings(&self, name: &str) -> Vec<String> {
        let of = ("submodule", name);
        let mut left = Vec::new();
        let mut ours = Vec::new();
        for key in ["active", "url"] {
            let value = section_value(&self.after, of, key);
            if value != self.before.as_deref().and_then(|before| section_value(before, of, key)) {
                ours.extend(value.map(|value| (key, value)));
            }
        }
        let ours: Vec<(&str, &str)> = ours.iter().map(|(key, value)| (*key, value.as_str())).collect();
        let edited = ConfigEdit::begin_file(&self.file, OP).and_then(|held| {
            left.extend(changed_in_sections(held.text(), of, &ours).into_iter().map(|now| {
                format!("{now} in the repository's configuration was set by another program meanwhile and stays")
            }));
            match restore_sections(held.text(), &self.before, &Some(self.after.clone()), of, &ours) {
                Some(text) => held.commit(&text),
                None => Ok(()),
            }
        });
        if let Err(error) = edited {
            for (key, _) in &ours {
                left.push(format!("submodule.{name}.{key} is still in the repository's configuration: {error:#}"));
            }
        }
        left
    }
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
                            lines.push(format!("  {remote}\t{}", shown_address(&String::from_utf8_lossy(address))));
                        }
                    }
                    lines
                })
                .unwrap_or_default();
            return Err(git_error(
                format!(
                    "fatal: A git directory for '{name}' is found locally with remote(s):\n{}\nIf you want to reuse this \
                     local git directory instead of cloning again from\n  {}\nuse the '--force' option. If the \
                     local git directory is not the correct repo\nor you are unsure what this means choose another name \
                     with the '--name' option.",
                    remotes.join("\n"),
                    shown_address(&realrepo)
                ),
                128,
            ));
        }
        let modules_file = worktree.join(".gitmodules");
        // Git clones, writes through the link and then cannot stage it: an index never holds that link
        if modules_file.symlink_metadata().is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(git_error(
                "error: invalid path '.gitmodules' (it is a symbolic link); nothing was changed",
                128,
            ));
        }
        if let Err(error) = std::fs::read(&modules_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(git_error(format!("fatal: could not read .gitmodules: {error}"), 128));
        }
        cancel.check()?;
        let own_config = checkout.common_directory.join("config");
        // 3. the repository and its files
        let mut created = Created::default();
        let place = Place { name, path: relative, url: &realrepo, recorded: None, branch };
        if let Err(error) = self.place_submodule(checkout, &place, progress, cancel, None, &mut created) {
            return Err(created.undo_after(error));
        }
        // a test's chance to be the other program that writes while the clone runs
        let _ = crate::native_write::failpoint("submodule-add:placed");
        // 4 and 5
        let mut modules_written = None;
        let mut settings_written = None;
        let outcome = (|| -> Result<()> {
            cancel.check()?;
            // (each file is read, changed and replaced under one lock: what another program saved during the clone is in it)
            let section = |key: &str| format!("submodule.{name}.{key}");
            let (path_key, url_key, branch_key) = (section("path"), section("url"), section("branch"));
            let mut declared = vec![(path_key.as_str(), relative), (url_key.as_str(), url)];
            declared.extend(branch.filter(|branch| !branch.is_empty()).map(|branch| (branch_key.as_str(), branch)));
            modules_written = Some(Written::write(&modules_file, |_| Ok(declared))?);
            let active_key = section("active");
            settings_written = Some(Written::write(&own_config, |_| {
                let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
                let mut settings = vec![(url_key.as_str(), realrepo.as_str())];
                if !Self::is_active(&config, name) {
                    settings.push((active_key.as_str(), "true"));
                }
                Ok(settings)
            })?);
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
                if let Some(written) = &settings_written {
                    left.extend(written.take_back_settings(name));
                }
                if let Some(written) = &modules_written {
                    left.extend(written.take_back_whole());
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
