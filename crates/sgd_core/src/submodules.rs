//! Submodules without the cost of Git's recursive status: the workspace status leaves their content out
//! (`--ignore-submodules=dirty`), and "changed inside" is read per submodule afterwards, in the background.
//! Port of `GitRepository.Submodules.cs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::index::{IndexStamp, index_stamp, read_index};
use crate::model::{RepositoryLocation, SubmoduleCheckout};
use crate::process::{StreamOptions, full_path};
use crate::stamp::{file_stamp_of, includes, index_stamp_of};
use crate::submodule_folder::SubmoduleFolder;
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Mode of a gitlink (a submodule's commit) in the index: 0160000.
const GITLINK_MODE: u32 = 0xE000;

/// The arguments of the status read inside one submodule (`has_changes_inside`); the speed-up's warm-up runs the same
/// command in each initialized submodule, so the untracked cache it stores there is the one this read uses.
/// C#: `SubmoduleStatusArguments`.
pub const SUBMODULE_STATUS_ARGUMENTS: [&str; 4] = ["status", "--porcelain=v2", "-z", "--no-renames"];

/// A gitlink: its path in the superproject and the commit the index records.
pub(crate) struct Gitlink {
    pub path: String,
    pub recorded: String,
    /// It has the skip-worktree bit. Whether its folder is there all the same only the disk tells, so nobody may leave it out
    /// for the bit alone (`native_submodule_content`, `a_submodule_outside_that_is_checked_out_is_listed_with_its_edits`).
    pub is_left_out: bool,
}

/// What an index says of submodules.
#[derive(Default)]
pub(crate) struct Gitlinks {
    pub links: Vec<Gitlink>,
    /// The file `.gitmodules` has the skip-worktree bit: that it is not there does not mean that there are no submodules.
    declared_outside: bool,
}

/// The last indexes' gitlinks, by index path, length and write time (no parsed index is kept). C#: `_gitlinks`.
pub(crate) type GitlinkCache = Mutex<HashMap<PathBuf, (IndexStamp, Arc<Gitlinks>)>>;

/// The bytes of a small file without the blanks around them; `None` on any I/O error. They can be a path or the name of
/// a reference, which need not be UTF-8. C#: `File.ReadAllText(..).Trim()`.
pub(crate) fn read_trimmed(path: &Path) -> Option<Vec<u8>> {
    Some(crate::held_file::read(path).ok()?.trim_ascii().to_vec())
}

/// A submodule path inside the checkout, with '/': not empty, not rooted, no "." or ".." part. C#: `SubmodulePath`
/// (its `ArgumentException` is a plain error here).
pub fn submodule_path(path: &str) -> Result<String> {
    let relative = path.trim().replace('\\', "/").trim_matches('/').to_string();
    if relative.is_empty()
        || Path::new(&relative).is_absolute()
        || relative.contains(':')
        || relative.split('/').any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
    {
        return Err(crate::cancel::invalid_argument("Choose a folder inside this checkout, such as libs/web."));
    }
    Ok(relative)
}

/// C#: `Path.TrimEndingDirectorySeparator` (a root keeps its separator).
pub(crate) fn trim_separator(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

impl Git {
    /// The checkout's initialized submodules, from its index (gitlinks) and their `.git` files or folders, without a
    /// Git process. Empty for a bare repository or a checkout without submodules; `None` when the index cannot be
    /// read here (missing, a split index, an unknown format). C#: `ListSubmoduleCheckouts`.
    pub fn list_submodule_checkouts(&self, checkout: &RepositoryLocation) -> Option<Vec<SubmoduleCheckout>> {
        let Some(worktree) = &checkout.worktree_path else { return Some(Vec::new()) };
        let mut submodules = Vec::new();
        for Gitlink { path, .. } in &self.declared_gitlinks(checkout, worktree)?.links {
            // (one behind a link is not this checkout's)
            let Some(folder) = SubmoduleFolder::to_read(worktree, path) else { continue };
            if let Some(git_directory) = submodule_git_directory(&folder) {
                let directory = folder.to_path_buf();
                let stamp = submodule_stamp(&git_directory);
                submodules.push(SubmoduleCheckout { path: path.clone(), directory, git_directory, stamp });
            }
        }
        Some(submodules)
    }

    /// The gitlinks of a checkout that has submodules, else none. They are declared in `.gitmodules`: without that file the
    /// index is not read at all, unless there are patterns that can have left the file out.
    pub(crate) fn declared_gitlinks(&self, checkout: &RepositoryLocation, worktree: &Path) -> Option<Arc<Gitlinks>> {
        let is_declared = worktree.join(".gitmodules").is_file();
        if !is_declared && !checkout.git_directory.join("info").join("sparse-checkout").is_file() {
            return Some(Arc::default());
        }
        let found = self.gitlinks(&checkout.git_directory.join("index"))?;
        Some(if is_declared || found.declared_outside { found } else { Arc::default() })
    }

    /// The index's gitlinks, in the index's order. C#: `Gitlinks`.
    pub(crate) fn gitlinks(&self, index_path: &Path) -> Option<Arc<Gitlinks>> {
        let begun = SystemTime::now();
        let stamp = index_stamp(index_path)?;
        if let Some((cached, links)) = self.inner.state.gitlinks.lock().unwrap().get(index_path)
            && *cached == stamp
        {
            return Some(links.clone());
        }
        let index = read_index(index_path, self.format_at(index_path.parent()?)?)?;
        if index.has_extension("link") {
            return None;
        }
        let links: Option<Vec<Gitlink>> = index
            .entries
            .iter()
            .filter(|entry| entry.mode == GITLINK_MODE && entry.stage == 0)
            .map(|entry| {
                let recorded = index.oid(entry).ok()?.to_string();
                Some(Gitlink { path: entry.path.clone(), recorded, is_left_out: entry.skip_worktree })
            })
            .collect();
        let declared_outside = index.find(".gitmodules").is_some_and(|entry| entry.skip_worktree);
        let links = Arc::new(Gitlinks { links: links?, declared_outside });
        // Cached only when the file did not move while it was read.
        if stamp.is_certain(begun) && index_stamp(index_path) == Some(stamp) {
            let mut cache = self.inner.state.gitlinks.lock().unwrap();
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(index_path.to_path_buf(), (stamp, links.clone()));
        }
        Some(links)
    }

    /// Whether the submodule's checkout has modified or untracked files: what Git's recursive status reports as
    /// "modified content" or "untracked content" (it runs `git status --porcelain=2` inside the submodule; any entry
    /// counts). Git stops as soon as the first entry arrives. Status and the index stay with Git.
    /// C#: `HasChangesInsideAsync`.
    pub fn has_changes_inside(&self, submodule: &SubmoduleCheckout, cancel: &Cancel) -> Result<bool> {
        if self.is_native() {
            return Ok(self.native_changes_inside(submodule, cancel)? > 0);
        }
        let mut found = false;
        self.stream_submodule_status(submodule, cancel, &mut |_| {
            found = true;
            false
        })?;
        Ok(found)
    }

    /// Streams the entries of the status read inside a submodule (`SUBMODULE_STATUS_ARGUMENTS`; C#:
    /// `StreamAsync(..., '\0', 4096, ...)`): `on_entry` gets each non-empty record and returns false to stop Git.
    pub(crate) fn stream_submodule_status(
        &self,
        submodule: &SubmoduleCheckout,
        cancel: &Cancel,
        on_entry: &mut dyn FnMut(String) -> bool,
    ) -> Result<()> {
        let args: Vec<String> = SUBMODULE_STATUS_ARGUMENTS.iter().map(|argument| argument.to_string()).collect();
        let options = StreamOptions { cancel: Some(cancel.clone()), ..Default::default() };
        self.process().stream(&submodule.directory, &args, b'\0', 4096, &options, &mut |record| {
            record.is_empty() || on_entry(record)
        })
    }

    /// The workspace status may leave the submodules' content out: no configuration file Git reads for this checkout
    /// (its repository and worktree configuration, the global and system files with their includes, `.gitmodules`)
    /// sets a submodule ignore rule (`submodule.<name>.ignore`, `diff.ignoreSubmodules`), and no environment variable
    /// adds configuration. With a rule, `--ignore-submodules=dirty` would override it, so Git's own answer is read.
    /// C#: `CanLeaveSubmoduleContent`.
    pub fn can_leave_submodule_content(&self, checkout: &RepositoryLocation) -> bool {
        let Some(worktree) = &checkout.worktree_path else { return true };
        let set = |key: &str| self.variable_os(key).is_some_and(|value| !value.is_empty());
        if set("GIT_CONFIG_PARAMETERS") || set("GIT_CONFIG_COUNT") || set("GIT_CONFIG") {
            return false;
        }
        let mut files: Vec<PathBuf> = vec![
            checkout.common_directory.join("config"),
            checkout.git_directory.join("config.worktree"),
            worktree.join(".gitmodules"),
        ];
        let locations = self.locations().current();
        // Global: GIT_CONFIG_GLOBAL replaces the usual files.
        match self.variable("GIT_CONFIG_GLOBAL").filter(|value| !value.is_empty()) {
            Some(global) => files.push(PathBuf::from(global)),
            None => match &locations {
                Some(locations) => files.extend(locations.config_global.iter().cloned()),
                None => return false, // Where Git reads its global configuration is not known yet.
            },
        }
        // System: none with GIT_CONFIG_NOSYSTEM; GIT_CONFIG_SYSTEM replaces the installation's file. Git ignores
        // %ProgramData%\Git\config.
        if !is_true(self.variable("GIT_CONFIG_NOSYSTEM").as_deref()) {
            match self.variable("GIT_CONFIG_SYSTEM").filter(|value| !value.is_empty()) {
                Some(system) => files.push(PathBuf::from(system)),
                None => match locations.as_ref().and_then(|locations| locations.config_system.clone()) {
                    Some(installed) => files.push(installed),
                    None => return false,
                },
            }
        }
        let mut seen: Vec<&PathBuf> = Vec::new();
        for file in &files {
            if seen.contains(&file) {
                continue;
            }
            seen.push(file);
            if sets_submodule_ignore(file) || includes(file).iter().any(|include| sets_submodule_ignore(include)) {
                return false;
            }
        }
        true
    }
}

/// The submodule's Git directory: its `.git` folder, or the one its `.git` file names; `None` when not initialized.
/// C#: `SubmoduleGitDirectory`.
pub(crate) fn submodule_git_directory(directory: &Path) -> Option<PathBuf> {
    let dot_git = directory.join(".git");
    let candidate = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file()
        && let Some(text) = read_trimmed(&dot_git)
        && let Some(rest) = text.strip_prefix(b"gitdir:")
    {
        full_path(directory.join(crate::paths::from_bytes(rest.trim_ascii())?))
    } else {
        return None;
    };
    candidate.join("HEAD").is_file().then_some(candidate)
}

/// Sizes and write times of the submodule's index, HEAD, HEAD's branch, packed references and exclude file; with a
/// reftable the list of its tables, which every reference is in.
/// C#: `SubmoduleStamp`.
pub(crate) fn submodule_stamp(git_directory: &Path) -> String {
    let mut files: Vec<PathBuf> = vec![git_directory.join("packed-refs"), git_directory.join("info").join("exclude")];
    files.extend(crate::ref_store::files::head_stamp_files(git_directory));
    match crate::ref_store::head_bytes(git_directory) {
        Ok(bytes) => {
            let head = bytes.trim_ascii();
            if let Some(name) = head.strip_prefix(b"ref: ").and_then(|name| crate::paths::from_bytes(name.trim_ascii()))
            {
                files.push(git_directory.join(name));
            }
            files.push(crate::paths::from_bytes(head).unwrap_or_else(|| PathBuf::from("?")));
        }
        Err(_) => files.push(PathBuf::from("?")),
    }
    // C#: `FileStamps.Combine`.
    let index = index_stamp_of(&git_directory.join("index"));
    std::iter::once(index).chain(files.iter().map(|file| file_stamp_of(file))).map(|stamp| stamp + "|").collect()
}

/// Git's boolean reading of an environment variable's value (set, and not 0, false, no or off). C#: `IsTrue`.
fn is_true(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        !value.is_empty() && !matches!(value.trim().to_lowercase().as_str(), "0" | "false" | "no" | "off")
    })
}

/// A line "ignore = …" or "ignoreSubmodules = …" (any case, any section): a cautious, cheap text test (C#: the regex
/// `^\s*ignore(submodules)?\s*(=|$)`, ignoring case, per line).
pub(crate) fn sets_submodule_ignore(file: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(file) else { return false };
    if !metadata.is_file() || metadata.len() > 1 << 20 {
        return false;
    }
    match crate::held_file::read(file) {
        Ok(bytes) => ignore_setting(&String::from_utf8_lossy(&bytes)),
        Err(_) => true,
    }
}

pub(crate) fn ignore_setting(text: &str) -> bool {
    // After the keyword: blanks (not a line break), then "=" or the end of the line.
    fn settled(rest: &str) -> bool {
        let rest = rest.trim_start_matches(|c: char| c.is_whitespace() && c != '\n');
        rest.is_empty() || rest.starts_with('=') || rest.starts_with('\n')
    }
    text.split('\n').any(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        let Some(rest) = line.strip_prefix("ignore") else { return false };
        rest.strip_prefix("submodules").is_some_and(settled) || settled(rest)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ignore_setting_is_found_in_any_section_and_case() {
        assert!(ignore_setting("[submodule \"a\"]\n\tpath = a\n\tignore = all\n"));
        assert!(ignore_setting("[diff]\n\tignoreSubmodules = untracked\n"));
        assert!(ignore_setting("[diff]\n  IGNORESUBMODULES=all\r\n"));
        assert!(ignore_setting("ignore\n"));
        assert!(!ignore_setting("[core]\n\tignorecase = true\n\tignoreStat = true\n"));
        assert!(!ignore_setting("[submodule \"a\"]\n\tpath = ignore = x\n"));
        assert!(!ignore_setting(""));
    }

    #[test]
    fn a_submodule_path_stays_inside_the_checkout() {
        assert_eq!(submodule_path(" /libs\\a/ ").unwrap(), "libs/a");
        assert_eq!(submodule_path("tools/lint").unwrap(), "tools/lint");
        for refused in
            ["", "  ", "/", "../outside", "libs/../x", "./libs", "a//b", "C:/elsewhere", ".git", "libs/.GIT/x"]
        {
            let error = submodule_path(refused).unwrap_err();
            assert_eq!(error.to_string(), "Choose a folder inside this checkout, such as libs/web.", "{refused}");
        }
    }

    #[test]
    fn booleans_of_variables_follow_git() {
        assert!(is_true(Some("1")));
        assert!(is_true(Some("yes")));
        assert!(!is_true(Some(" Off ")));
        assert!(!is_true(Some("0")));
        assert!(!is_true(Some("")));
        assert!(!is_true(None));
    }
}
