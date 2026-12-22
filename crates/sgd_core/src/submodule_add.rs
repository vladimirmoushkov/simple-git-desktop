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
                            let key = entry.name().unwrap_or_default().to_string();
                            let remote = key.trim_start_matches("remote.").trim_end_matches(".url").to_string();
                            lines.push(format!("  {remote}\t{}", entry.value().unwrap_or_default()));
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
        let had_url = config.get_string(&url_key).is_ok();
        let had_active = config.get_string(&active_key).is_ok();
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
            wrote_url = !had_url;
            if !Self::is_active(&config, name) {
                set_config(self, Some(checkout), ConfigScope::Local, &active_key, Some("true"))?;
                wrote_active = !had_active;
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
                if wrote_active {
                    let _ = set_config(self, Some(checkout), ConfigScope::Local, &active_key, None);
                }
                if wrote_url {
                    let _ = set_config(self, Some(checkout), ConfigScope::Local, &url_key, None);
                }
                // `git config --unset` leaves the section's header behind; the repository had none before this call
                if !had_url && !had_active {
                    remove_empty_section(&repo.commondir().join("config"), name);
                }
                let _ = match &previous_modules {
                    Some(bytes) => std::fs::write(&modules_file, bytes),
                    None => std::fs::remove_file(&modules_file),
                };
                Err(created.undo_after(error))
            }
        }
    }
}

/// Removes the header `[submodule "<name>"]` of `config` when no setting is left under it (the header an unset leaves).
/// The file is read under `config.lock`, as Git's own rewrite does, so a change made between the read and the rename cannot
/// be lost; a lock somebody else holds leaves the (harmless) header where it is. The file is bytes, not text (a name in it
/// can be Latin-1): every byte outside the header's line stays. A program that writes without the lock is looked for just
/// before the rename.
fn remove_empty_section(config: &Path, name: &str) {
    // (a config that is a link: Git locks and replaces the file it leads to)
    let Ok(config) = std::fs::canonicalize(config) else { return };
    let Some(file_name) = config.file_name() else { return };
    let mut lock_name = file_name.to_os_string();
    lock_name.push(".lock");
    let lock = config.with_file_name(lock_name);
    let Ok(mut file) = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) else { return };
    let replaced = (|| {
        let bytes = std::fs::read(&config).ok()?;
        let header = format!("[submodule \"{}\"]", name.replace('\\', "\\\\").replace('"', "\\\""));
        let lines: Vec<&[u8]> = bytes.split_inclusive(|byte| *byte == b'\n').collect();
        let at = lines.iter().position(|line| line.trim_ascii_end() == header.as_bytes())?;
        // what follows up to the next section is blank, or the section is not empty
        let next = lines[at + 1..].iter().map(|line| line.trim_ascii_start()).find(|line| !line.is_empty());
        if next.is_some_and(|line| !line.starts_with(b"[")) {
            return None;
        }
        let kept = [lines[..at].concat(), lines[at + 1..].concat()].concat();
        std::io::Write::write_all(&mut file, &kept).and_then(|()| file.sync_all()).ok()?;
        // the new file keeps the mode of the old one (a config made private stays private)
        std::fs::set_permissions(&lock, std::fs::metadata(&config).ok()?.permissions()).ok()?;
        (std::fs::read(&config).ok()? == bytes).then_some(())
    })();
    drop(file);
    if replaced.is_none() || std::fs::rename(&lock, &config).is_err() {
        let _ = std::fs::remove_file(&lock);
    }
}

#[cfg(test)]
mod config_tests {
    use super::remove_empty_section;

    fn folder(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("simplegit-subadd-{name}-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn the_empty_section_is_removed_through_config_lock_and_a_held_lock_leaves_the_file_alone() {
        let root = folder("config");
        let config = root.join("config");
        let text = "[core]\n\tbare = false\n[submodule \"libs\"]\n[remote \"origin\"]\n\turl = x\n";
        std::fs::write(&config, text).unwrap();
        // somebody else holds config.lock: nothing is written, and their lock is not removed
        std::fs::write(root.join("config.lock"), "theirs").unwrap();
        remove_empty_section(&config, "libs");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        assert_eq!(std::fs::read_to_string(root.join("config.lock")).unwrap(), "theirs");
        std::fs::remove_file(root.join("config.lock")).unwrap();
        remove_empty_section(&config, "libs");
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = x\n"
        );
        assert!(!root.join("config.lock").exists(), "the lock is released");
        // bytes that are not UTF-8, line ends and blank lines stay as they are
        let bytes = b"[user]\r\n\tname = J\xf6rg\r\n[submodule \"li\\\"bs\"]\n\n\n[x \"\xe9\"]\n\ty = \xff";
        std::fs::write(&config, bytes).unwrap();
        remove_empty_section(&config, "li\"bs");
        assert_eq!(
            std::fs::read(&config).unwrap().escape_ascii().to_string(),
            b"[user]\r\n\tname = J\xf6rg\r\n\n\n[x \"\xe9\"]\n\ty = \xff".escape_ascii().to_string()
        );
        // a section with a setting stays
        std::fs::write(&config, "[submodule \"libs\"]\n\turl = y\n").unwrap();
        remove_empty_section(&config, "libs");
        assert!(std::fs::read_to_string(&config).unwrap().contains("url = y"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The file's text. The section's removal replaces the file by renaming one over it, and a read in that moment can find
    /// it missing (on Windows, a rename over a file is not one step for a reader): the reader tries again.
    fn read_again(path: &std::path::Path) -> String {
        for _ in 0..2000 {
            if let Ok(text) = std::fs::read_to_string(path) {
                return text;
            }
            std::thread::yield_now();
        }
        std::fs::read_to_string(path).unwrap()
    }

    /// Git rewrites the file under `config.lock`, reading it after it took the lock. A writer that commits while the
    /// header is being removed must not lose its setting (a read before the lock could return the older text and write it
    /// over the writer's). The two run against each other many times; every setting the writer committed must be there.
    #[test]
    fn a_setting_committed_while_the_empty_section_is_removed_is_not_lost() {
        let root = folder("config-race");
        let config = root.join("config");
        let writes = 400;
        let writer = {
            let (config, lock) = (config.clone(), root.join("config.lock"));
            std::thread::spawn(move || {
                for index in 0..writes {
                    // Git's own order: take the lock, read, write the lock, rename it over the file
                    let mut file = loop {
                        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                            Ok(file) => break file,
                            Err(_) => std::thread::yield_now(),
                        }
                    };
                    let mut text = read_again(&config);
                    text.push_str(&format!("[extra \"{index}\"]\n\tkey = {index}\n"));
                    std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
                    drop(file);
                    std::fs::rename(&lock, &config).unwrap();
                }
            })
        };
        std::fs::write(&config, "[submodule \"libs\"]\n").unwrap();
        while !writer.is_finished() {
            remove_empty_section(&config, "libs");
            // put the header back (under the lock, as the writer does) so that there is something to remove again
            let lock = root.join("config.lock");
            if let Ok(mut file) = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                let mut text = read_again(&config);
                if !text.contains("[submodule \"libs\"]") {
                    text.insert_str(0, "[submodule \"libs\"]\n");
                }
                std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
                drop(file);
                std::fs::rename(&lock, &config).unwrap();
            }
        }
        writer.join().unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        for index in 0..writes {
            assert!(text.contains(&format!("[extra \"{index}\"]\n\tkey = {index}\n")), "setting {index} was lost");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
