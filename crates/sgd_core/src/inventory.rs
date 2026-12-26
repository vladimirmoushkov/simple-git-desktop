//! Branches, worktrees and remotes in one read, in-process when the answer can be reproduced exactly. Port of
//! `GitRepository.Inventory.cs`.

use crate::Git;
use crate::model::*;
use crate::native::{ReadRoute, config_has, same_path};
use crate::object_id::Format;
use crate::parse::lines;
use crate::process::full_path;
use anyhow::Result;
use git2::{Config, ReferenceType, Repository};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A `core.worktree` that names the very folder the checkout was opened at (a submodule's) changes nothing the
/// inventory reads: references and configuration are in the Git directory.
fn core_worktree_allows_the_checkout(config: &git2::Config, location: &RepositoryLocation) -> bool {
    use crate::native_open::{WorktreeSetting, core_worktree_setting};
    match location.worktree_path.as_deref() {
        // read as Git's setup reads it for the checkout asked about: the handle is the common one, whose merged
        // configuration also holds the main working folder's `config.worktree`
        Some(folder) => matches!(
            core_worktree_setting(config, &location.git_directory, &location.common_directory, folder),
            WorktreeSetting::Ignored | WorktreeSetting::NamesTheFolder
        ),
        None => !config_has(config, "core.worktree"),
    }
}

/// The worktree that has the reference `name` checked out. Its HEAD can have the other spelling of an accent, where the disk
/// has one file for both.
fn occupied_by(occupied: &HashMap<&str, &Path>, name: &str) -> Option<PathBuf> {
    let alike = || occupied.iter().find(|(head, _)| crate::same_names::is_one_file(head, name)).map(|(_, path)| path);
    occupied.get(name).or_else(|| if name.is_ascii() { None } else { alike() }).map(full_path)
}

impl Git {
    /// Branches, worktrees and remotes, equal to `branches`, `worktrees` and the remote names. Read in-process (no Git
    /// process) when the repository's layout and configuration are ones whose answer this library reproduces
    /// exactly; otherwise with the three Git commands in parallel. C#: `ReadInventoryAsync`.
    ///
    /// With `previous`, returns it (with the new stamp, the same shared lists) when nothing that affects the
    /// inventory changed since it was read.
    pub fn read_inventory(
        &self,
        location: &RepositoryLocation,
        previous: Option<&RepositoryInventory>,
    ) -> Result<RepositoryInventory> {
        self.inventory(location, previous).map_err(|error| crate::held_file::told(location, error))
    }

    fn inventory(
        &self,
        location: &RepositoryLocation,
        previous: Option<&RepositoryInventory>,
    ) -> Result<RepositoryInventory> {
        // The stamp is taken first: a change during the read makes the next comparison differ.
        let stamp = self.read_repository_stamp(location);
        if let Some(previous) = previous
            && !stamp.compare_to(Some(&previous.stamp)).intersects(RepositoryChanges::INVENTORY)
        {
            return Ok(RepositoryInventory { stamp, ..previous.clone() });
        }
        crate::ref_store::packed_order::check(&location.common_directory)?;
        if self.read_options().inventory != ReadRoute::Command
            && let Some(native) = self.try_read_inventory(location, &stamp)
        {
            return Ok(native);
        }

        self.no_command_route("read the branches, worktrees and remotes", || {
            "the repository's layout or configuration (an included configuration file, a remotes folder, a symbolic \
             branch or a link in its path) is not one that is read exactly yet"
                .to_string()
        })?;
        let (branches, worktrees, remotes) = std::thread::scope(|scope| {
            let branches = scope.spawn(|| self.branches(location));
            let worktrees = scope.spawn(|| self.worktrees(location));
            let remotes = scope.spawn(|| self.remote_names(location));
            (branches.join(), worktrees.join(), remotes.join())
        });
        Ok(RepositoryInventory {
            branches: Arc::new(joined(branches)?),
            worktrees: Arc::new(joined(worktrees)?),
            remotes: Arc::new(joined(remotes)?),
            stamp,
        })
    }

    /// `git remote`: the names of the remotes (C#: `ListRemotesAsync`, which the transport module ports; this is the
    /// read the inventory's command route needs).
    fn remote_names(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        let result = self.run(location.command_directory(), &["remote"])?;
        result.ensure_success(&[])?;
        Ok(lines(&result.output).into_iter().map(str::to_string).collect())
    }

    /// The in-process inventory, or None when a guard fails (then Git's commands answer). Public for the tests that
    /// compare it with Git's own answer. C#: `TryReadInventory`.
    #[doc(hidden)]
    pub fn try_read_inventory(
        &self,
        location: &RepositoryLocation,
        stamp: &RepositoryStamp,
    ) -> Option<RepositoryInventory> {
        self.standard_attribute_files()?;
        // Opened on the common directory: a handle on a linked worktree lacks the repository configuration.
        let common = RepositoryLocation { git_directory: location.common_directory.clone(), ..location.clone() };
        let lease = self.engine().open(self, &location.common_directory, &common)?;
        let repo = lease.repository();
        let config = repo.config().ok()?;
        if !same_path(repo.path(), &location.common_directory)
            || !core_worktree_allows_the_checkout(&config, location)
            || crate::native::unreadable_include(&config).is_some()
            || has_entries(&location.common_directory.join("remotes"))
            || has_entries(&location.common_directory.join("branches"))
        {
            return None;
        }

        let worktrees = read_worktrees(repo, location, &config)?;

        // for-each-ref --sort=refname refs/heads/ with %(worktreepath): byte order, symbolic refs left to Git.
        let mut occupied: HashMap<&str, &Path> = HashMap::new();
        for item in &worktrees {
            if let Some(head) = &item.head_ref {
                occupied.entry(head.as_str()).or_insert(&item.worktree.path);
            }
        }
        let mut branches: Vec<(Vec<u8>, BranchReference)> = Vec::new();
        for (name, target) in crate::ref_store::branches_below(repo, &["refs/heads/"])? {
            let name = name.as_str();
            let short = name.strip_prefix("refs/heads/")?;
            if target.is_none() {
                continue; // a symbolic branch: that entry only is left out
            }
            branches.push((
                name.as_bytes().to_vec(),
                BranchReference { name: short.to_string(), worktree_path: occupied_by(&occupied, name) },
            ));
        }
        branches.sort_by(|left, right| left.0.cmp(&right.0));

        // `git remote`: every subsection name of remote.<name>.<key> at any level, sorted by bytes.
        let mut remotes: Vec<String> = Vec::new();
        let entries = config.entries(None).ok()?;
        entries
            .for_each(|entry| {
                let Ok(key) = entry.name() else { return };
                if key.len() >= "remote.".len()
                    && key[.."remote.".len()].eq_ignore_ascii_case("remote.")
                    && let Some(last) = key.rfind('.')
                    && last > "remote.".len()
                {
                    let name = &key["remote.".len()..last];
                    if !remotes.iter().any(|seen| seen == name) {
                        remotes.push(name.to_string());
                    }
                }
            })
            .ok()?;
        remotes.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));

        Some(RepositoryInventory {
            branches: Arc::new(branches.into_iter().map(|item| item.1).collect()),
            worktrees: Arc::new(worktrees.into_iter().map(|item| item.worktree).collect()),
            remotes: Arc::new(remotes),
            stamp: *stamp,
        })
    }

    /// Local and remote-tracking branches with their tips, as `for-each-ref --sort=refname refs/heads/ refs/remotes/`
    /// lists them (symbolic references such as `origin/HEAD` left out), or None when a guard of the inventory read
    /// fails.
    pub(crate) fn try_branch_tips(&self, location: &RepositoryLocation) -> Option<Vec<BranchTip>> {
        self.standard_attribute_files()?;
        let common = RepositoryLocation { git_directory: location.common_directory.clone(), ..location.clone() };
        let lease = self.engine().open(self, &location.common_directory, &common)?;
        let repo = lease.repository();
        let config = repo.config().ok()?;
        if !same_path(repo.path(), &location.common_directory)
            || !core_worktree_allows_the_checkout(&config, location)
            || crate::native::unreadable_include(&config).is_some()
        {
            return None;
        }
        let worktrees = read_worktrees(repo, location, &config)?;
        let mut occupied: HashMap<&str, &Path> = HashMap::new();
        for item in &worktrees {
            if let Some(head) = &item.head_ref {
                occupied.entry(head.as_str()).or_insert(&item.worktree.path);
            }
        }
        let mut found: Vec<(Vec<u8>, BranchTip)> = Vec::new();
        for (name, target) in crate::ref_store::branches_below(repo, &["refs/heads/", "refs/remotes/"])? {
            let name = name.as_str();
            let (short, is_remote) = if let Some(short) = name.strip_prefix("refs/remotes/") {
                (short, true)
            } else if let Some(short) = name.strip_prefix("refs/heads/") {
                (short, false)
            } else {
                continue;
            };
            // origin/HEAD and other symbolic references; a symbolic branch is left out the same way
            let Some(tip) = target else { continue };
            found.push((
                name.as_bytes().to_vec(),
                BranchTip {
                    name: short.to_string(),
                    reference: name.to_string(),
                    tip: tip.to_string(),
                    is_remote,
                    worktree_path: if is_remote { None } else { occupied_by(&occupied, name) },
                },
            ));
        }
        found.sort_by(|left, right| left.0.cmp(&right.0));
        let mut branches: Vec<BranchTip> = found.into_iter().map(|item| item.1).collect();
        branches.sort_by_key(|branch| branch.is_remote);
        Some(branches)
    }
}

/// The result of a read thread; a panic in it is an error of the read.
fn joined<T>(result: std::thread::Result<Result<T>>) -> Result<T> {
    result.unwrap_or_else(|_| Err(anyhow::anyhow!("A read failed.")))
}

struct NativeWorktree {
    worktree: Worktree,
    head_ref: Option<String>,
}

/// `git worktree list --porcelain -z` (builtin/worktree.c, worktree.c): the main worktree first, then the linked
/// ones with a readable gitdir file, sorted by path with core.ignorecase's rule; prunable when the recorded location
/// no longer exists (unless locked). None for anything unusual of the repository itself; a linked worktree that cannot be
/// read is listed as far as it can be (see [`linked_worktree`]). C#: `ReadWorktrees`.
fn read_worktrees(repo: &Repository, location: &RepositoryLocation, config: &Config) -> Option<Vec<NativeWorktree>> {
    let common = real_path(Path::new(location.common_directory.to_string_lossy().trim_end_matches(['\\', '/'])));
    let bare = config.get_bool("core.bare").ok() == Some(true);
    if bare != repo.is_bare() {
        return None;
    }
    let main_path = if common.file_name().is_some_and(|name| name == ".git") {
        common.parent()?.to_path_buf()
    } else {
        common.clone()
    };
    let short = |reference: &Option<String>| {
        reference.as_deref().map(|r| r.strip_prefix("refs/heads/").unwrap_or(r).to_string())
    };
    let mut items = Vec::new();
    if bare {
        items.push(NativeWorktree {
            worktree: Worktree {
                path: full_path(&main_path),
                head: None,
                branch: None,
                is_main: true,
                is_bare: true,
                is_detached: false,
                is_locked: false,
                lock_reason: None,
                is_prunable: false,
                prune_reason: None,
                removal_pending: false,
            },
            head_ref: read_head_ref(&common)?,
        });
    } else {
        let main = head(repo, &common)?;
        items.push(NativeWorktree {
            worktree: Worktree {
                path: full_path(&main_path),
                head: Some(main.id.clone()),
                branch: short(&main.reference),
                is_main: true,
                is_bare: false,
                is_detached: main.reference.is_none(),
                is_locked: false,
                lock_reason: None,
                is_prunable: false,
                prune_reason: None,
                removal_pending: false,
            },
            head_ref: main.reference,
        });
    }

    let mut linked: Vec<NativeWorktree> = Vec::new();
    let metadata = common.join("worktrees");
    if metadata.is_dir() {
        for entry in std::fs::read_dir(&metadata).ok()?.flatten() {
            let entry = entry.path();
            if !entry.is_dir() {
                continue;
            }
            let gitdir = entry.join("gitdir");
            if !gitdir.is_file() {
                continue; // Git skips entries without a readable gitdir file.
            }
            linked.extend(linked_worktree(repo, &entry, &gitdir));
        }
    }
    let ignore_case = config.get_bool("core.ignorecase").ok() == Some(true);
    linked.sort_by(|left, right| compare_paths(&left.worktree.path, &right.worktree.path, ignore_case));
    items.extend(linked);
    Some(items)
}

/// The linked worktree of the registration `entry`; None for one that is left out of the list.
///
/// One whose folder has a name that is not text, or a file of whose registration cannot be read, is listed with what is
/// known of it and the reason as its lock: a locked worktree is offered neither for removal nor as missing, and the
/// engine could not find or prove this one. (Git lists the first as it is, and leaves out one whose `gitdir` it cannot
/// read.)
fn linked_worktree(repo: &Repository, entry: &Path, gitdir: &Path) -> Option<NativeWorktree> {
    let mut unknown: Option<String> = None;
    let mut path = entry.to_path_buf();
    let mut there = true;
    match std::fs::read(gitdir) {
        Ok(recorded) => {
            let recorded = recorded.trim_ascii_end();
            let folder = recorded.strip_suffix(b"/.git").unwrap_or(recorded);
            match (crate::paths::from_bytes(recorded), crate::paths::from_bytes(folder)) {
                // A relative path (extensions.relativeWorktrees) is not followed: that worktree only is left out.
                (Some(recorded), _) if !recorded.is_absolute() => return None,
                (Some(recorded), Some(folder)) => {
                    there = recorded.exists();
                    path = full_path(folder);
                }
                _ => {}
            }
            if std::str::from_utf8(recorded).is_err() {
                unknown = Some("the path of its folder is not UTF-8 text, which this app cannot work with yet".into());
            }
        }
        Err(error) => unknown = Some(format!("its registration cannot be read ({error})")),
    }
    let state = head(repo, entry);
    if state.is_none() {
        unknown.get_or_insert_with(|| "its HEAD cannot be read".into());
    }
    // (a locked worktree is not offered as missing, so the reason says it)
    if let Some(why) = unknown.as_mut().filter(|_| !there) {
        why.push_str("; its folder is missing");
    }
    let mut lock_reason = None;
    let lock_file = entry.join("locked");
    if lock_file.is_file() {
        lock_reason = Some(match std::fs::read(&lock_file) {
            Ok(reason) => String::from_utf8_lossy(&reason).trim_end_matches('\n').to_string(),
            Err(error) => format!("the reason cannot be read ({error})"),
        });
    }
    let lock_reason = lock_reason.filter(|reason| !reason.is_empty() || unknown.is_none()).or(unknown);
    let prunable = lock_reason.is_none() && !there;
    let (id, reference) = state.map_or((None, None), |state| (Some(state.id), state.reference));
    Some(NativeWorktree {
        worktree: Worktree {
            path,
            branch: reference.as_deref().map(|name| name.strip_prefix("refs/heads/").unwrap_or(name).to_string()),
            is_main: false,
            is_bare: false,
            is_detached: id.is_some() && reference.is_none(),
            is_locked: lock_reason.is_some(),
            lock_reason,
            is_prunable: prunable,
            prune_reason: prunable.then(|| "gitdir file points to non-existent location".to_string()),
            // a removal of ours that stopped after it deleted the folder (this runs on the worker that lists)
            removal_pending: prunable
                && id.as_deref().is_some_and(|id| {
                    Format::of(repo).is_ok_and(|ids| crate::native_worktree_remove::marker_matches_gone(entry, id, ids))
                }),
            head: id,
        },
        head_ref: reference,
    })
}

/// `fspathcmp`: strcmp, or strcasecmp (ASCII case folding) with core.ignorecase. C#: `ComparePaths`.
fn compare_paths(left: &Path, right: &Path, ignore_case: bool) -> Ordering {
    let normal = |path: &Path| path.to_string_lossy().replace('\\', "/").into_bytes();
    let fold = |byte: &u8| if ignore_case { byte.to_ascii_lowercase() } else { *byte };
    let (a, b) = (normal(left), normal(right));
    a.iter().map(fold).cmp(b.iter().map(fold))
}

/// A worktree's HEAD: (object ID or zeros when unborn, symbolic target or None when detached).
struct HeadState {
    id: String,
    reference: Option<String>,
}

/// C#: `Head`.
fn head(repo: &Repository, git_dir: &Path) -> Option<HeadState> {
    let ids = Format::of(repo).ok()?;
    let text = crate::ref_store::head_text(git_dir).ok()?;
    let text = text.trim_end_matches(['\n', '\r']);
    if let Some(target) = text.strip_prefix("ref: ") {
        if !target.starts_with("refs/heads/") {
            return None;
        }
        return match repo.find_reference(target) {
            Err(error) if error.code() == git2::ErrorCode::NotFound => {
                Some(HeadState { id: ids.zero_hex().to_string(), reference: Some(target.to_string()) })
            }
            Err(_) => None,
            Ok(reference) => {
                let id = reference.target().filter(|_| reference.kind() == Some(ReferenceType::Direct))?.to_string();
                Some(HeadState { id, reference: Some(target.to_string()) })
            }
        };
    }
    ids.is_written_id(text).then(|| HeadState { id: text.to_string(), reference: None })
}

/// The name HEAD points at, if it does. None when it cannot be read.
fn read_head_ref(git_dir: &Path) -> Option<Option<String>> {
    let text = crate::ref_store::head_text(git_dir).ok()?;
    Some(text.trim_end_matches(['\n', '\r']).strip_prefix("ref: ").map(str::to_string))
}

fn has_entries(directory: &Path) -> bool {
    std::fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_some())
}

/// The path as Git prints it for the main worktree (`git worktree list`). Git for Windows asks the system for the final path of
/// the folder (`GetFinalPathNameByHandle`, which `std::fs::canonicalize` also calls): every link is resolved and the case of every
/// name is the one on disk (a path written in other capitals comes out as the folder is named; probed against Git 2.56.1), and the
/// verbatim prefix is taken off (`\\?\UNC\server\share` is `\\server\share`). A path that cannot be resolved stays as it is.
fn real_path(path: &Path) -> PathBuf {
    let lexical = full_path(path);
    match std::fs::canonicalize(&lexical) {
        Ok(final_path) => PathBuf::from(without_verbatim_prefix(&final_path.to_string_lossy())),
        Err(_) => lexical,
    }
}

/// `\\?\C:\x` and `\\??\C:\x` are `C:\x`; `\\?\UNC\server\share\x` is `\\server\share\x`. Anything else is unchanged.
pub(crate) fn without_verbatim_prefix(text: &str) -> String {
    for prefix in [r"\\?\", r"\??\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if let Some(share) = rest.strip_prefix(r"UNC\") {
                return format!(r"\\{share}");
            }
            return rest.to_string();
        }
    }
    text.to_string()
}

#[cfg(test)]
mod real_path_tests {
    use super::*;

    #[test]
    fn verbatim_prefixes_are_taken_off_the_way_a_path_is_written_normally() {
        assert_eq!(without_verbatim_prefix(r"\\?\C:\Users\Ada\repo"), r"C:\Users\Ada\repo");
        assert_eq!(without_verbatim_prefix(r"\??\C:\Users\Ada\repo"), r"C:\Users\Ada\repo");
        assert_eq!(without_verbatim_prefix(r"\\?\UNC\srv\share\Repo\x"), r"\\srv\share\Repo\x");
        assert_eq!(without_verbatim_prefix(r"\??\UNC\srv\share"), r"\\srv\share");
        // a path that is written normally, a mixed-case one and a relative target stay as they are (no case folding)
        assert_eq!(without_verbatim_prefix(r"c:\USERS\ada\Repo"), r"c:\USERS\ada\Repo");
        assert_eq!(without_verbatim_prefix(r"\\srv\Share\x"), r"\\srv\Share\x");
        assert_eq!(without_verbatim_prefix(r"..\other\Folder"), r"..\other\Folder");
        assert_eq!(without_verbatim_prefix("/home/ada/repo"), "/home/ada/repo");
    }

    #[cfg(windows)]
    #[test]
    fn a_path_in_other_capitals_comes_out_in_the_case_on_disk() {
        let folder = std::env::temp_dir().join(format!("simplegit-realpath-{}", std::process::id()));
        let on_disk = folder.join("MixedCase");
        std::fs::create_dir_all(&on_disk).unwrap();
        let swapped = PathBuf::from(on_disk.to_string_lossy().to_uppercase());
        let said = real_path(&swapped);
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(said.file_name().unwrap(), "MixedCase", "{}", said.display());
        assert!(!said.to_string_lossy().starts_with(r"\\?\"), "{}", said.display());
    }
}
