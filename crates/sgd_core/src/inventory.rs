//! Branches, worktrees and remotes in one read, in-process when the answer can be reproduced exactly. Port of
//! `GitRepository.Inventory.cs`.

use crate::Git;
use crate::branch_details::{BranchDetails, details_of};
use crate::cancel::Cancel;
use crate::model::*;
use crate::native::{Lease, ReadRoute, config_has, same_path};
use crate::object_id::Format;
use crate::parse::lines;
use crate::process::full_path;
use crate::ref_store::{BRANCHES, Found, branches_to_show};
use anyhow::Result;
use git2::{Config, ReferenceType, Repository};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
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

/// What a view shows of the branches besides the inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BranchParts {
    /// `Git::read_branch_details`.
    pub details: bool,
    /// `Git::list_branch_tips`.
    pub tips: bool,
}

/// The answer of `Git::read_branches`: all of it is about the branches of the same moment.
#[derive(Debug, Clone)]
pub struct BranchesRead {
    pub inventory: RepositoryInventory,
    /// None when it was not asked for.
    pub details: Option<BranchDetails>,
    /// None when they were not asked for.
    pub tips: Option<Vec<BranchTip>>,
}

/// The branches that the worktrees have checked out, by the names of the list `found`: a HEAD can name its branch in other
/// capitals, or with the other spelling of an accent, where the disk has one file for both.
struct InUse<'a> {
    folders: HashMap<&'a str, &'a Path>,
    /// The one of the checkout that is read.
    current: Option<&'a str>,
}

impl<'a> InUse<'a> {
    fn read(common: &Path, found: &'a [Found], worktrees: &'a [NativeWorktree], own: Option<&Path>) -> InUse<'a> {
        let listed: HashSet<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        let mut in_use = InUse { folders: HashMap::new(), current: None };
        for item in worktrees {
            let Some(head) = &item.head_ref else { continue };
            let Some(name) = crate::ref_store::own_names::listed_for_head(common, &listed, head) else { continue };
            in_use.folders.entry(name).or_insert(&item.worktree.path);
            if own.is_some_and(|own| same_path(own, &item.worktree.path)) {
                in_use.current = Some(name);
            }
        }
        in_use
    }

    fn folder(&self, name: &str) -> Option<PathBuf> {
        self.folders.get(name).map(full_path)
    }
}

/// for-each-ref --sort=refname refs/heads/ with %(worktreepath): byte order, symbolic refs left to Git.
fn branches_of(found: &[Found], in_use: &InUse<'_>) -> Vec<BranchReference> {
    let mut branches: Vec<BranchReference> = Vec::new();
    for (name, target) in found {
        // (a symbolic branch: that entry only is left out)
        if let (Some(short), Some(_)) = (name.strip_prefix("refs/heads/"), target) {
            branches.push(BranchReference { name: short.to_string(), worktree_path: in_use.folder(name) });
        }
    }
    branches.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
    branches
}

/// `git remote`: every subsection name of remote.<name>.<key> at any level, sorted by bytes.
fn remotes_of(config: &Config) -> Option<Vec<String>> {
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
    Some(remotes)
}

/// The local branches, then the remote-tracking ones, each sorted by name; symbolic ones (`origin/HEAD`) are left out.
fn tips_of(found: &[Found], in_use: &InUse<'_>) -> Vec<BranchTip> {
    let mut branches: Vec<BranchTip> = Vec::new();
    for (name, target) in found {
        let (short, is_remote) = if let Some(short) = name.strip_prefix("refs/remotes/") {
            (short, true)
        } else if let Some(short) = name.strip_prefix("refs/heads/") {
            (short, false)
        } else {
            continue;
        };
        let Some(tip) = target else { continue };
        branches.push(BranchTip {
            name: short.to_string(),
            reference: name.clone(),
            tip: tip.to_string(),
            is_remote,
            worktree_path: if is_remote { None } else { in_use.folder(name) },
        });
    }
    branches.sort_by(|left, right| {
        left.is_remote.cmp(&right.is_remote).then_with(|| left.name.as_bytes().cmp(right.name.as_bytes()))
    });
    branches
}

impl Git {
    /// The inventory and the wanted parts from one read of the references: a branch that is changed, made or deleted
    /// meanwhile is in all of them as it was, or in none, and the next read has it as it is. Nothing is kept. A file of a
    /// reference that another program holds is the error of all of them.
    pub fn read_branches(
        &self,
        location: &RepositoryLocation,
        parts: BranchParts,
        cancel: &Cancel,
    ) -> Result<BranchesRead> {
        cancel.check()?;
        let ask = || self.branches_read(location, parts, cancel);
        let read = crate::held_file::one_read(|| Some(location.clone()), ask);
        read.map_err(|error| crate::held_file::told_branches(location, error))
    }

    fn branches_read(
        &self,
        location: &RepositoryLocation,
        parts: BranchParts,
        cancel: &Cancel,
    ) -> Result<BranchesRead> {
        // (first, as in `inventory`)
        let stamp = self.read_repository_stamp(location);
        crate::ref_store::packed_order::check(&location.common_directory)?;
        if self.read_options().inventory != ReadRoute::Command
            && (self.is_native() || !parts.tips)
            && let Ok(read) = self.try_read_branches(location, &stamp, parts, cancel)
        {
            return read;
        }
        // (what is not read exactly in-process: each part answers for itself)
        let inventory = self.inventory(location, None)?;
        let details = if parts.details { Some(self.read_branch_details(location, cancel)?) } else { None };
        let tips = if parts.tips { Some(self.list_branch_tips(location)?) } else { None };
        Ok(BranchesRead { inventory, details, tips })
    }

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
        let read = crate::held_file::one_read(|| Some(location.clone()), || self.inventory(location, previous));
        read.map_err(|error| crate::held_file::told_branches(location, error))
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
        let mut unread = NOT_EXACT;
        if self.read_options().inventory != ReadRoute::Command {
            match self.inventory_in_process(location, &stamp) {
                Ok(native) => return Ok(native),
                Err(why) => unread = why,
            }
        }

        self.no_command_route("read the branches, worktrees and remotes", || {
            unread.why.or_else(|| crate::ref_store::why_not_all(&location.common_directory)).unwrap_or_else(|| {
                "the repository's layout or configuration (an included configuration file, a remotes folder, a \
                 symbolic branch or a link in its path) is not one that is read exactly yet"
                    .to_string()
            })
        })?;
        let (branches, worktrees, remotes) = std::thread::scope(|scope| {
            let branches = scope.spawn(|| self.branches(location));
            let worktrees = scope.spawn(|| self.worktrees(location));
            let remotes = scope.spawn(|| self.remote_names(location));
            (branches.join(), worktrees.join(), remotes.join())
        });
        let branches = joined(branches)?;
        let is_own = |branch: &&BranchReference| match (&branch.worktree_path, &location.worktree_path) {
            (Some(path), Some(own)) => same_path(path, own),
            _ => false,
        };
        Ok(RepositoryInventory {
            current: branches.iter().find(is_own).map(|branch| branch.name.clone()),
            branches: Arc::new(branches),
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
        self.inventory_in_process(location, stamp).ok()
    }

    fn inventory_in_process(
        &self,
        location: &RepositoryLocation,
        stamp: &RepositoryStamp,
    ) -> Read<RepositoryInventory> {
        let read = self.try_read_branches(location, stamp, BranchParts::default(), &Cancel::new())?;
        read.map(|read| read.inventory).map_err(|_| NOT_EXACT)
    }

    /// `Unread` when a guard fails; the error inside is only the cancellation.
    fn try_read_branches(
        &self,
        location: &RepositoryLocation,
        stamp: &RepositoryStamp,
        parts: BranchParts,
        cancel: &Cancel,
    ) -> Read<Result<BranchesRead>> {
        let lease = self.common_handle(location).ok_or(NOT_EXACT)?;
        let repo = lease.repository();
        let config = repo.config().map_err(|_| NOT_EXACT)?;
        if has_entries(&location.common_directory.join("remotes"))
            || has_entries(&location.common_directory.join("branches"))
        {
            return Err(NOT_EXACT);
        }
        let worktrees = read_worktrees(repo, location, &config)?;
        let folders = if parts == BranchParts::default() { &BRANCHES[..1] } else { &BRANCHES[..] };
        let found = branches_to_show(repo, folders).map_err(Unread::of_all)?;
        #[cfg(test)]
        if let Some(change) = tests::MEANWHILE.take() {
            change();
        }
        let details = if parts.details {
            // (a linked worktree can have settings of its own)
            let own = match same_path(&location.git_directory, &location.common_directory) {
                true => None,
                false => Some(Repository::open(&location.git_directory).map_err(|_| NOT_EXACT)?),
            };
            match details_of(own.as_ref().unwrap_or(repo), &found, cancel) {
                Ok(details) => Some(details),
                Err(error) => return Ok(Err(error)),
            }
        } else {
            None
        };
        let in_use = InUse::read(repo.commondir(), &found, &worktrees, location.worktree_path.as_deref());
        let current = in_use.current.and_then(|name| name.strip_prefix("refs/heads/")).map(str::to_string);
        let branches = branches_of(&found, &in_use);
        let tips = parts.tips.then(|| tips_of(&found, &in_use));
        let inventory = RepositoryInventory {
            current,
            branches: Arc::new(branches),
            remotes: Arc::new(remotes_of(&config).ok_or(NOT_EXACT)?),
            worktrees: Arc::new(worktrees.into_iter().map(|item| item.worktree).collect()),
            stamp: *stamp,
        };
        Ok(Ok(BranchesRead { inventory, details, tips }))
    }

    /// The repository, opened on the common directory (a handle on a linked worktree lacks the repository configuration), or
    /// None when its layout or configuration is not one that is read exactly.
    fn common_handle(&self, location: &RepositoryLocation) -> Option<Lease<'_>> {
        self.standard_attribute_files()?;
        let common = RepositoryLocation { git_directory: location.common_directory.clone(), ..location.clone() };
        let lease = self.engine().open(self, &location.common_directory, &common)?;
        let config = lease.repository().config().ok()?;
        let is_exact = same_path(lease.repository().path(), &location.common_directory)
            && core_worktree_allows_the_checkout(&config, location)
            && crate::native::unreadable_include(&config).is_none();
        is_exact.then_some(lease)
    }

    /// Local and remote-tracking branches with their tips, as `for-each-ref --sort=refname refs/heads/ refs/remotes/`
    /// lists them (symbolic references such as `origin/HEAD` left out). An error when a guard of the inventory read
    /// fails, with the reason where there is one.
    pub(crate) fn try_branch_tips(
        &self,
        location: &RepositoryLocation,
    ) -> std::result::Result<Vec<BranchTip>, Option<String>> {
        let lease = self.common_handle(location).ok_or(None)?;
        let repo = lease.repository();
        let config = repo.config().map_err(|_| None)?;
        let worktrees = read_worktrees(repo, location, &config).map_err(|unread| unread.why)?;
        let found = branches_to_show(repo, &BRANCHES)?;
        let in_use = InUse::read(repo.commondir(), &found, &worktrees, None);
        Ok(tips_of(&found, &in_use))
    }
}

type Read<T> = std::result::Result<T, Unread>;

/// The answer is not read here.
struct Unread {
    /// The reason, where it is more than that the repository is not one that is read exactly.
    why: Option<String>,
    /// The references of all worktrees cannot be read now.
    is_of_all: bool,
}

const NOT_EXACT: Unread = Unread { why: None, is_of_all: false };

impl Unread {
    fn of_all(why: Option<String>) -> Unread {
        Unread { why, is_of_all: true }
    }

    fn of_head(self) -> Unread {
        Unread { why: self.why.map(|why| format!("HEAD cannot be read ({why})")), ..self }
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

/// `git worktree list --porcelain -z`: the main worktree first, then the linked ones with a readable gitdir file,
/// sorted by path with core.ignorecase's rule; prunable when the recorded location no longer exists (unless locked).
/// None for anything unusual of the repository itself; a linked worktree that cannot be read is listed as far as it can
/// be (see [`linked_worktree`]). C#: `ReadWorktrees`.
fn read_worktrees(repo: &Repository, location: &RepositoryLocation, config: &Config) -> Read<Vec<NativeWorktree>> {
    let common = real_path(Path::new(location.common_directory.to_string_lossy().trim_end_matches(['\\', '/'])));
    let bare = config.get_bool("core.bare").ok() == Some(true);
    if bare != repo.is_bare() {
        return Err(NOT_EXACT);
    }
    let main_path = if common.file_name().is_some_and(|name| name == ".git") {
        common.parent().ok_or(NOT_EXACT)?.to_path_buf()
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
            head_ref: read_head_ref(&common).map_err(Unread::of_head)?,
        });
    } else {
        let main = head(repo, &common).map_err(Unread::of_head)?;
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
        for entry in std::fs::read_dir(&metadata).map_err(|_| NOT_EXACT)?.flatten() {
            let entry = entry.path();
            if !entry.is_dir() {
                continue;
            }
            let gitdir = entry.join("gitdir");
            if !gitdir.is_file() {
                continue; // Git skips entries without a readable gitdir file.
            }
            linked.extend(linked_worktree(repo, &entry, &gitdir)?);
        }
    }
    let ignore_case = config.get_bool("core.ignorecase").ok() == Some(true);
    linked.sort_by(|left, right| compare_paths(&left.worktree.path, &right.worktree.path, ignore_case));
    items.extend(linked);
    Ok(items)
}

/// The linked worktree of the registration `entry`; None for one that is left out of the list. An error when the
/// references of all worktrees cannot be read now: that is no fault of this one.
///
/// One whose folder has a name that is not text, or a file of whose registration cannot be read, is listed with what is
/// known of it and the reason as its lock: a locked worktree is offered neither for removal nor as missing, and the
/// engine could not find or prove this one. (Git lists the first as it is, and leaves out one whose `gitdir` it cannot
/// read.)
fn linked_worktree(repo: &Repository, entry: &Path, gitdir: &Path) -> Read<Option<NativeWorktree>> {
    let mut unknown: Option<String> = None;
    let mut path = entry.to_path_buf();
    let mut there = true;
    match std::fs::read(gitdir) {
        Ok(recorded) => {
            // (an empty file: Git leaves that one out)
            if recorded.is_empty() {
                return Ok(None);
            }
            match crate::worktree_place::recorded(entry, &recorded) {
                Some(place) => {
                    there = place.dot_git.exists();
                    path = full_path(place.folder);
                }
                // (a line without a path names nothing that is there)
                None => there = !recorded.trim_ascii().is_empty(),
            }
            if std::str::from_utf8(&recorded).is_err() {
                unknown = Some("the path of its folder is not UTF-8 text, which this app cannot work with yet".into());
            }
        }
        Err(error) => unknown = Some(format!("its registration cannot be read ({error})")),
    }
    let state = match head(repo, entry) {
        Ok(state) => Some(state),
        Err(unread) if unread.is_of_all => return Err(unread),
        Err(unread) => {
            let why = unread.why.map(|why| format!(" ({why})")).unwrap_or_default();
            unknown.get_or_insert_with(|| format!("its HEAD cannot be read{why}"));
            None
        }
    };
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
    Ok(Some(NativeWorktree {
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
    }))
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
fn head(repo: &Repository, git_dir: &Path) -> Read<HeadState> {
    let ids = Format::of(repo).map_err(|_| NOT_EXACT)?;
    let text = head_text(git_dir)?;
    let text = text.trim_end_matches(['\n', '\r']);
    if let Some(target) = text.strip_prefix("ref: ") {
        if !target.starts_with("refs/heads/") {
            return Err(NOT_EXACT);
        }
        let id = match repo.find_reference(target) {
            Err(error) if error.code() == git2::ErrorCode::NotFound => ids.zero_hex().to_string(),
            // (a file is that of one branch; tables are read as a whole)
            Err(error) => {
                let why = Some(crate::config_value::said(&error));
                return Err(Unread { why, is_of_all: crate::ref_store::has_tables(repo.commondir()) });
            }
            Ok(reference) => {
                let id = reference.target().filter(|_| reference.kind() == Some(ReferenceType::Direct));
                id.ok_or(NOT_EXACT)?.to_string()
            }
        };
        return Ok(HeadState { id, reference: Some(target.to_string()) });
    }
    ids.is_written_id(text).then(|| HeadState { id: text.to_string(), reference: None }).ok_or(NOT_EXACT)
}

/// What HEAD holds in the Git folder `git_dir`.
fn head_text(git_dir: &Path) -> Read<String> {
    let why = |error: std::io::Error| Unread { why: Some(error.to_string()), is_of_all: false };
    crate::ref_store::head_text(git_dir).map_err(why)
}

/// The name HEAD points at, if it does.
fn read_head_ref(git_dir: &Path) -> Read<Option<String>> {
    let text = head_text(git_dir)?;
    Ok(text.trim_end_matches(['\n', '\r']).strip_prefix("ref: ").map(str::to_string))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;
    use std::cell::RefCell;

    type Change = Box<dyn FnOnce()>;

    thread_local! {
        /// Done once, when a read has the list of the references and none of its parts yet.
        pub(super) static MEANWHILE: RefCell<Option<Change>> = const { RefCell::new(None) };
    }

    const ALL: BranchParts = BranchParts { details: true, tips: true };

    /// `main` is one behind `origin/main`, `side` follows `main`, `old` follows a branch that is not there; the name is made
    /// for a change.
    fn repository(sandbox: &common::Sandbox, is_packed: bool) -> PathBuf {
        let folder = sandbox.init("r");
        let git = |arguments: &[&str]| common::run(&folder, arguments);
        for text in ["one\n", "two\n"] {
            sandbox.write(&folder, "f", text);
            sandbox.commit(&folder, text.trim());
        }
        git(&["branch", "-M", "main"]);
        git(&["remote", "add", "origin", "https://example.invalid/r"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&["update-ref", "refs/remotes/origin/work", "HEAD"]);
        git(&["reset", "-q", "--hard", "HEAD^"]);
        for name in ["side", "old", "work"] {
            git(&["branch", "-q", name]);
        }
        for (name, remote, merge) in
            [("main", "origin", "main"), ("work", "origin", "work"), ("side", ".", "main"), ("old", "origin", "gone")]
        {
            git(&["config", &format!("branch.{name}.remote"), remote]);
            git(&["config", &format!("branch.{name}.merge"), &format!("refs/heads/{merge}")]);
        }
        if is_packed {
            git(&["pack-refs", "--all"]);
        }
        folder
    }

    /// The parts, in the words of `git for-each-ref`: name, and for a local branch its upstream with the counts.
    fn told(read: &BranchesRead) -> (Vec<String>, Vec<String>, Vec<String>) {
        let details = read.details.as_ref().unwrap();
        let tips = read.tips.as_ref().unwrap();
        let names = read.inventory.branches.iter().map(|branch| {
            let follows =
                details.tracking.get(&branch.name).map_or(String::new(), |one| match (one.ahead, one.behind) {
                    (Some(ahead), Some(behind)) => format!("{} {ahead} {behind}", one.upstream),
                    _ => format!("{} gone", one.upstream),
                });
            format!("{} {follows}", branch.name)
        });
        let locals = names.collect();
        (
            locals,
            details.remote_branches.clone(),
            tips.iter().map(|tip| format!("{} {}", tip.reference, tip.tip)).collect(),
        )
    }

    /// The same from Git.
    fn gits(folder: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
        let lines = |arguments: &[&str]| -> Vec<String> {
            common::run(folder, arguments).lines().map(str::to_string).collect()
        };
        let listed = lines(&[
            "for-each-ref",
            "--format=%(refname:lstrip=2)|%(upstream:lstrip=2)|%(upstream:track,nobracket)",
            "refs/heads/",
        ]);
        let locals = listed.iter().map(|line| {
            let fields: Vec<&str> = line.split('|').collect();
            let count = |word: &str| {
                let found = fields[2].split(", ").find_map(|part| part.strip_prefix(word));
                found.map_or("0", str::trim).to_string()
            };
            let follows = match (fields[1], fields[2]) {
                ("", _) => String::new(),
                (upstream, "gone") => format!("{upstream} gone"),
                (upstream, _) => format!("{upstream} {} {}", count("ahead"), count("behind")),
            };
            format!("{} {follows}", fields[0])
        });
        (
            locals.collect(),
            lines(&["for-each-ref", "--format=%(refname:lstrip=2)", "refs/remotes/"]),
            lines(&["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads/", "refs/remotes/"]),
        )
    }

    /// Whatever happens to a branch while the parts are made, they agree, and the next read has the change.
    #[test]
    fn the_parts_of_one_read_are_of_one_moment() {
        crate::network_stage::in_own_process("inventory::tests::the_parts_of_one_read_are_of_one_moment", || {
            let changes: [(&str, &[&str]); 6] = [
                ("a branch moves", &["update-ref", "refs/heads/work", "refs/remotes/origin/main"]),
                ("an upstream moves", &["update-ref", "refs/remotes/origin/main", "refs/heads/work"]),
                ("a branch appears", &["update-ref", "refs/heads/new", "refs/remotes/origin/main"]),
                ("an upstream appears", &["update-ref", "refs/remotes/origin/gone", "refs/heads/work"]),
                ("a branch goes", &["update-ref", "-d", "refs/heads/work"]),
                ("an upstream goes", &["update-ref", "-d", "refs/remotes/origin/main"]),
            ];
            for is_packed in [false, true] {
                for (what, arguments) in changes {
                    let sandbox = common::Sandbox::new("one_moment");
                    let folder = repository(&sandbox, is_packed);
                    let git = common::native(Vec::new());
                    let location = git.open(&folder).unwrap();
                    let before = gits(&folder);
                    let at = folder.clone();
                    let arguments = arguments.to_vec();
                    MEANWHILE.set(Some(Box::new(move || drop(common::run(&at, &arguments)))));
                    let read = git.read_branches(&location, ALL, &Cancel::new()).unwrap();
                    let after = gits(&folder);
                    assert_ne!(before, after, "{what}");
                    assert_eq!(told(&read), before, "{what}, packed: {is_packed}");
                    let next = git.read_branches(&location, ALL, &Cancel::new()).unwrap();
                    assert_eq!(told(&next), after, "{what}, packed: {is_packed}, the next read");
                    // an inventory that is compared with the first one's stamp sees the change as well
                    let inventory = git.read_inventory(&location, Some(&read.inventory)).unwrap();
                    assert_eq!(inventory.branches, next.inventory.branches, "{what}");
                    // each part alone says the same
                    assert_eq!(next.details, Some(git.read_branch_details(&location, &Cancel::new()).unwrap()));
                    assert_eq!(next.tips, Some(git.list_branch_tips(&location).unwrap()));
                }
            }
        });
    }

    /// A linked worktree has its own settings, a cancellation is one, and what was not asked for is not there.
    #[test]
    fn one_read_answers_for_the_checkout() {
        crate::network_stage::in_own_process("inventory::tests::one_read_answers_for_the_checkout", || {
            let sandbox = common::Sandbox::new("one_read_linked");
            let folder = repository(&sandbox, false);
            common::run(&folder, &["worktree", "add", "-q", "../linked", "side"]);
            common::run(&folder, &["config", "extensions.worktreeConfig", "true"]);
            let linked = folder.parent().unwrap().join("linked");
            common::run(&linked, &["config", "--worktree", "branch.work.merge", "refs/heads/main"]);
            let git = common::native(Vec::new());
            for at in [&folder, &linked] {
                let location = git.open(at).unwrap();
                let read = git.read_branches(&location, ALL, &Cancel::new()).unwrap();
                assert_eq!(told(&read), gits(at), "{}", at.display());
                assert_eq!(read.inventory.worktrees, git.read_inventory(&location, None).unwrap().worktrees);
                let bare = git.read_branches(&location, BranchParts::default(), &Cancel::new()).unwrap();
                assert!(bare.details.is_none() && bare.tips.is_none());
                assert_eq!(bare.inventory.branches, read.inventory.branches);
                let cancel = Cancel::new();
                let at_once = cancel.clone();
                MEANWHILE.set(Some(Box::new(move || at_once.cancel())));
                let error = git.read_branches(&location, ALL, &cancel).unwrap_err();
                assert!(error.is::<crate::cancel::Cancelled>(), "{error:#}");
            }
        });
    }

    /// A file that nobody holds and that is no good takes no list away: that branch is left out, as Git leaves it out.
    #[cfg(unix)]
    #[test]
    fn a_bad_file_takes_no_list_away() {
        use std::os::unix::fs::PermissionsExt;
        crate::network_stage::in_own_process("inventory::tests::a_bad_file_takes_no_list_away", || {
            for name in ["refs/heads/work", "refs/remotes/origin/work"] {
                for (what, content, mode) in [("empty", "", 0o600), ("junk", "junk\n", 0o600), ("locked", "x", 0o000)] {
                    let sandbox = common::Sandbox::new("one_read_bad");
                    let folder = repository(&sandbox, false);
                    let git = common::native(Vec::new());
                    let location = git.open(&folder).unwrap();
                    let file = folder.join(".git").join(name);
                    std::fs::write(&file, content).unwrap();
                    std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
                    let read = git.read_branches(&location, ALL, &Cancel::new()).unwrap();
                    assert_eq!(told(&read), gits(&folder), "{name}, {what}");
                    assert_eq!(read.tips, Some(git.list_branch_tips(&location).unwrap()), "{name}, {what}");
                    assert_eq!(read.details, Some(git.read_branch_details(&location, &Cancel::new()).unwrap()));
                }
            }
        });
    }

    /// A file that is held ends every one of the reads, by its name. (Here it cannot be read, and counts as held.)
    #[cfg(unix)]
    #[test]
    fn a_held_file_is_the_answer_of_every_part() {
        use std::os::unix::fs::PermissionsExt;
        crate::network_stage::in_own_process("inventory::tests::a_held_file_is_the_answer_of_every_part", || {
            let names = [
                "refs/heads/work",
                "refs/heads/main",
                "refs/remotes/origin/work",
                "refs/remotes/origin/main",
                "packed-refs",
            ];
            for name in names {
                let sandbox = common::Sandbox::new("one_read_held");
                let folder = repository(&sandbox, false);
                common::run(&folder, &["tag", "packed"]);
                common::run(&folder, &["pack-refs"]);
                let git = common::native(Vec::new());
                let location = git.open(&folder).unwrap();
                let file = folder.join(".git").join(name);
                let mode = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
                mode(0o000);
                if std::fs::File::open(&file).is_ok() {
                    return; // (as root)
                }
                crate::held_file::HELD.set(Some(file.clone()));
                let mut said = vec![
                    ("all", git.read_branches(&location, ALL, &Cancel::new()).map(drop)),
                    ("details", git.read_branch_details(&location, &Cancel::new()).map(drop)),
                    ("tips", git.list_branch_tips(&location).map(drop)),
                ];
                // (the inventory has only the local branches)
                if !name.starts_with("refs/remotes/") {
                    said.push(("inventory", git.read_inventory(&location, None).map(drop)));
                }
                for (part, answer) in said {
                    let error = answer.expect_err(&format!("{name}, {part}"));
                    let busy = crate::errors::busy(&error).unwrap_or_else(|| panic!("{name}, {part}: {error:#}"));
                    assert!(busy.reason.contains(name), "{name}, {part}: {error:#}");
                }
                // the first opening: there is no list from before, and the checkout opens as far as it can
                let opened = git.open(&folder).unwrap();
                let shown = match git.status(&opened) {
                    // (that branch has no part in the status)
                    Ok(status) if name.ends_with("/work") => Some(status),
                    Ok(status) => panic!("{name}: {status:?}"),
                    Err(error) => {
                        assert!(
                            crate::errors::busy(&error).is_some_and(|busy| busy.reason.contains(name)),
                            "{error:#}"
                        );
                        git.status_without_changes(&opened, error).ok()
                    }
                };
                match shown {
                    // (a branch whose commit is not known must not look like one without commits)
                    None => assert_eq!(name, "refs/heads/main"),
                    Some(shown) => {
                        assert_eq!((shown.branch.as_deref(), shown.head.is_some()), (Some("main"), true), "{name}");
                        assert_eq!(shown.upstream.as_deref(), Some("origin/main"), "{name}");
                        assert_eq!(
                            shown.refused.is_some_and(|why| why.contains(name)),
                            !name.ends_with("/work"),
                            "{name}"
                        );
                    }
                }
                crate::held_file::HELD.set(None);
                mode(0o600);
                assert_eq!(told(&git.read_branches(&location, ALL, &Cancel::new()).unwrap()), gits(&folder), "{name}");
            }
        });
    }
}
