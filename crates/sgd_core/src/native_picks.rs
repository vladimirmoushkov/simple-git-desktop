//! The reads that only had a command route: the cherry-pick in progress, the commits a branch lacks (cherry-pick's
//! "missing" marks), full commit messages, a remote's URL, a branch's upstream and push URL, and the attribute check of
//! line staging. Each is answered with libgit2 and the engine's own parsers where it is provably what Git answers, and
//! is `Unsupported` with its reason where it is not (the built-in engine has no command route).
//!
//! Equivalence: `tests/native_picks.rs` compares each with the command Git on generated repositories.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::native::{
    RangeExclude, can_read_objects, charset_of, commit_record, date_zulu, decode_text, object_directory, walk_order,
};
use crate::object_id::{Format, IdSet};
use crate::process::{Decline, OrDecline};
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A handle for reading commits of the checkout `location` (HEAD is the checkout's own), or why not: a replaced or
/// grafted commit, or a handle opened somewhere else.
fn commit_handle<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
) -> Result<(crate::native::Lease<'a>, Option<bool>), Decline> {
    git.standard_attribute_files_reason()?;
    let zulu = date_zulu(git).or_decline("the way this Git prints dates is not known")?;
    let lease =
        git.engine().open(git, location.command_directory(), location).or_decline("the repository cannot be opened")?;
    if !can_read_objects(lease.repository(), location, true) {
        return Err(Decline::new(
            "the repository has replace refs or grafts, which libgit2 does not apply as Git does",
        ));
    }
    Ok((lease, zulu))
}

fn format_of(repo: &Repository) -> Result<Format, Decline> {
    Format::of(repo).or_decline("the format of the object ids is not known")
}

/// The full messages of `commits` as `git log --no-walk=unsorted --format=%B` prints them, trailing line breaks
/// trimmed; None for an ID that is not a commit.
pub(crate) fn read_messages(
    git: &Git,
    location: &RepositoryLocation,
    commits: &[String],
) -> Result<Vec<Option<String>>, Decline> {
    let (lease, _) = commit_handle(git, location)?;
    let repo = lease.repository();
    let ids = format_of(repo)?;
    let mut found = Vec::with_capacity(commits.len());
    for id in commits {
        let Some(commit) = ids.parse(id).ok().and_then(|id| repo.find_commit(id).ok()) else {
            found.push(None);
            continue;
        };
        let charset = charset_of(&commit).or_decline("a commit message is in a character set that is not converted")?;
        let text = decode_text(charset, commit.message_bytes())
            .or_decline("a commit message is in a character set that is not converted")?;
        found.push(Some(text.trim_end_matches(['\r', '\n']).to_string()));
    }
    Ok(found)
}

/// `git log --no-walk` of one commit named by `id` (an abbreviation, a name): None when it names no commit.
fn commit_named(repo: &Repository, id: &str, zulu: Option<bool>) -> Result<Option<Commit>, Decline> {
    let Ok(object) = repo.revparse_single(&format!("{id}^{{commit}}")) else { return Ok(None) };
    let Ok(commit) = object.peel_to_commit() else { return Ok(None) };
    commit_record(repo, commit.id(), zulu)
        .map(Some)
        .or_decline("a commit message is in a character set that is not converted")
}

/// The commits and applied list of a cherry-pick in progress (`read_cherry_pick_state`): the commit being picked, and
/// the commits `original..HEAD`, oldest first.
pub(crate) fn cherry_pick_commits(
    git: &Git,
    location: &RepositoryLocation,
    current: Option<&str>,
    original: Option<&str>,
) -> Result<(Option<Commit>, Vec<Commit>), Decline> {
    let (lease, zulu) = commit_handle(git, location)?;
    let repo = lease.repository();
    let current = match current {
        Some(id) => commit_named(repo, id, zulu)?,
        None => None,
    };
    let mut applied = Vec::new();
    if let Some(original) = original {
        let head = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
        let hidden = format_of(repo)?.parse(original).ok().filter(|id| repo.find_commit(*id).is_ok());
        if let (Some(head), Some(_)) = (head, hidden) {
            let ids = crate::native::range_walk(repo, head.id(), RangeExclude::Commit(original), usize::MAX)
                .or_decline("the commits of the sequence could not be listed")?;
            for id in ids.into_iter().rev() {
                applied.push(
                    commit_record(repo, id, zulu)
                        .or_decline("a commit message is in a character set that is not converted")?,
                );
            }
        }
    }
    Ok((current, applied))
}

// ---------------------------------------------------------------------------------------------------------------
// Missing commits

/// What a commit changes, for comparing two commits as `git patch-id --stable` does: None for a merge (Git gives
/// a merge no patch ID, so it never matches).
enum Patch {
    Merge,
    Id(Oid),
}

fn patch_of(repo: &Repository, commit: &git2::Commit<'_>) -> Result<Patch, Decline> {
    if commit.parent_count() > 1 {
        return Ok(Patch::Merge);
    }
    let tree = commit.tree().or_decline("a commit's tree cannot be read")?;
    let parent = match commit.parent(0) {
        Ok(parent) => Some(parent.tree().or_decline("a commit's tree cannot be read")?),
        Err(_) => None,
    };
    let mut options = git2::DiffOptions::new();
    options.context_lines(3).include_typechange(true);
    let diff = repo
        .diff_tree_to_tree(parent.as_ref(), Some(&tree), Some(&mut options))
        .or_decline("a commit's changes cannot be read")?;
    for delta in diff.deltas() {
        if delta.new_file().mode() == git2::FileMode::Commit {
            return Err(Decline::new("a commit changes a submodule, whose patch ID only Git computes"));
        }
        // Git hashes the mode lines of a patch: only plain files, whose mode is the one line both sides agree on.
        let plain = |mode: git2::FileMode| mode == git2::FileMode::Blob;
        let regular = match delta.status() {
            git2::Delta::Added => plain(delta.new_file().mode()),
            git2::Delta::Deleted => plain(delta.old_file().mode()),
            _ => plain(delta.old_file().mode()) && plain(delta.new_file().mode()),
        };
        if !regular {
            return Err(Decline::new(
                "a commit adds, removes or changes a file that is not a plain file (a mode or a link), whose patch ID only Git computes",
            ));
        }
    }
    if diff.deltas().len() == 0 {
        return Err(Decline::new("a commit changes nothing, whose patch ID only Git computes"));
    }
    let id = diff.patchid(None).or_decline("a commit's patch ID cannot be computed")?;
    // libgit2 knows a delta is binary only once it has loaded the delta's patch, which `patchid` just did: the flag is
    // read now (before, it was still clear, and two different changes of one binary file got one patch ID, which Git
    // tells apart).
    if diff.deltas().any(|delta| delta.flags().contains(git2::DiffFlags::BINARY)) {
        return Err(Decline::new("a commit changes a binary file, whose patch ID only Git computes"));
    }
    Ok(Patch::Id(id))
}

/// The commits of `tip` that `head` lacks, minus those whose change HEAD has (`rev-list --cherry-mark --right-only
/// head...tip`, the "+" lines); without a head every commit of the tip. At most `limit` of them (the second value is
/// false when it stopped there).
pub(crate) fn missing_commits(
    git: &Git,
    location: &RepositoryLocation,
    head: Option<&str>,
    tip: &str,
    limit: usize,
    cancel: &Cancel,
) -> Result<(HashSet<String>, bool), Decline> {
    let (lease, _) = commit_handle(git, location)?;
    let repo = lease.repository();
    let ids = format_of(repo)?;
    let tip_id = ids.parse(tip).ok().filter(|id| repo.find_commit(*id).is_ok());
    let Some(tip_id) = tip_id else { return Err(Decline::new("the tip is not a commit this read can find")) };
    let stop = |cancel: &Cancel| -> Result<(), Decline> {
        if cancel.is_cancelled() { Err(Decline::new("cancelled")) } else { Ok(()) }
    };
    let mut missing: HashSet<String> = HashSet::new();
    let Some(head) = head else {
        // Every commit of the tip, in Git's order (the limit cuts at the same place).
        let all = range_all(repo, tip_id).or_decline("the commits of the tip could not be listed")?;
        for id in all {
            if missing.len() >= limit {
                return Ok((missing, false));
            }
            missing.insert(id.to_string());
        }
        return Ok((missing, true));
    };
    let head_id = ids.parse(head).ok().filter(|id| repo.find_commit(*id).is_ok());
    let Some(head_id) = head_id else { return Err(Decline::new("HEAD is not a commit this read can find")) };
    let right = crate::native::range_walk(repo, tip_id, RangeExclude::Commit(&head_id.to_string()), usize::MAX)
        .or_decline("the commits of the tip could not be listed")?;
    let left = crate::native::range_walk(repo, head_id, RangeExclude::Commit(tip), usize::MAX)
        .or_decline("the commits of HEAD could not be listed")?;
    // A right commit is equal to a left one when their patch IDs are. Most right commits have no left twin; the paths
    // a commit touches rule that out without reading any text.
    let mut equal = IdSet::new();
    if !left.is_empty() {
        let signature = |commit: &git2::Commit<'_>| -> Result<Option<Vec<u8>>, Decline> {
            if commit.parent_count() > 1 {
                return Ok(None);
            }
            let tree = commit.tree().or_decline("a commit's tree cannot be read")?;
            let parent = match commit.parent(0) {
                Ok(parent) => Some(parent.tree().or_decline("a commit's tree cannot be read")?),
                Err(_) => None,
            };
            let diff = repo
                .diff_tree_to_tree(parent.as_ref(), Some(&tree), None)
                .or_decline("a commit's changes cannot be read")?;
            let mut paths: Vec<Vec<u8>> = diff
                .deltas()
                .map(|delta| {
                    let path = delta.new_file().path_bytes().or(delta.old_file().path_bytes()).unwrap_or_default();
                    let mut entry = path.to_vec();
                    entry.push(match delta.status() {
                        git2::Delta::Added => b'A',
                        git2::Delta::Deleted => b'D',
                        _ => b'M',
                    });
                    entry
                })
                .collect();
            paths.sort();
            Ok(Some(paths.join(&0u8)))
        };
        let mut right_signatures: HashMap<Vec<u8>, Vec<Oid>> = HashMap::new();
        for id in &right {
            stop(cancel)?;
            let commit = repo.find_commit(*id).or_decline("a commit cannot be read")?;
            if let Some(found) = signature(&commit)? {
                right_signatures.entry(found).or_default().push(*id);
            }
        }
        let mut listed = IdSet::new();
        let mut candidates: Vec<Oid> = Vec::new();
        let mut matching_left: Vec<Oid> = Vec::new();
        for id in &left {
            stop(cancel)?;
            let commit = repo.find_commit(*id).or_decline("a commit cannot be read")?;
            if let Some(found) = signature(&commit)?
                && let Some(twins) = right_signatures.get(&found)
            {
                candidates.extend(twins.iter().copied().filter(|id| listed.insert(*id)));
                matching_left.push(*id);
            }
        }
        let mut left_patches = IdSet::new();
        for id in matching_left {
            stop(cancel)?;
            let commit = repo.find_commit(id).or_decline("a commit cannot be read")?;
            if let Patch::Id(patch) = patch_of(repo, &commit)? {
                left_patches.insert(patch);
            }
        }
        for id in candidates {
            stop(cancel)?;
            let commit = repo.find_commit(id).or_decline("a commit cannot be read")?;
            if let Patch::Id(patch) = patch_of(repo, &commit)?
                && left_patches.contains(&patch)
            {
                equal.insert(id);
            }
        }
    }
    for id in right {
        if equal.contains(&id) {
            continue;
        }
        if missing.len() >= limit {
            return Ok((missing, false));
        }
        missing.insert(id.to_string());
    }
    Ok((missing, true))
}

impl crate::native::Within for IdSet {
    fn has(&self, id: &Oid) -> bool {
        self.contains(id)
    }
    fn size(&self) -> usize {
        self.len()
    }
}

/// Every commit reachable from `tip`, in Git's order.
fn range_all(repo: &Repository, tip: Oid) -> Option<Vec<Oid>> {
    let mut walk = repo.revwalk().ok()?;
    walk.push(tip).ok()?;
    let mut set = IdSet::new();
    for id in walk {
        set.insert(id.ok()?);
    }
    walk_order(repo, tip, Some(&set), 0, usize::MAX, None)
}

// ---------------------------------------------------------------------------------------------------------------
// Remotes and upstreams

/// A handle on the checkout or Git directory `directory`, its configuration included.
fn config_handle(git: &Git, directory: &Path) -> Result<(RepositoryLocation, Repository), Decline> {
    git.standard_attribute_files_reason()?;
    let location =
        git.open(directory).map_err(|error| Decline::new(format!("the repository cannot be opened ({error})")))?;
    let repo = Repository::open(location.command_directory()).or_decline("the repository cannot be opened")?;
    let config = repo.config().or_decline("the configuration cannot be read")?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(decline);
    }
    Ok((location, repo))
}

/// `git config --null --get-all remote.<name>.url`, the first value; None when the remote has no URL.
pub(crate) fn remote_url(git: &Git, location: &RepositoryLocation, name: &str) -> Result<Option<String>, Decline> {
    let (_, repo) = config_handle(git, location.command_directory())?;
    let config = repo.config().or_decline("the configuration cannot be read")?;
    let mut entries =
        config.multivar(&format!("remote.{name}.url"), None).or_decline("the configuration cannot be read")?;
    match entries.next() {
        Some(Ok(entry)) => {
            if !entry.has_value() {
                return Err(Decline::new("a remote's URL has no value"));
            }
            let value = std::str::from_utf8(entry.value_bytes()).or_decline("a remote's URL is not text")?;
            Ok(Some(value.to_string()))
        }
        Some(Err(_)) => Err(Decline::new("the configuration cannot be read")),
        None => Ok(None),
    }
}

/// `git remote get-url --push --all -- <remote>`: the push URLs, `url.<base>.insteadOf` and `pushInsteadOf` applied as
/// Git applies them (`network_native::remote_addresses`, which the engine's push follows too). A rule or an address
/// without a value, or one that is not text, stops Git or cannot be followed: it is a decline, never a guess.
pub(crate) fn push_urls(git: &Git, directory: &Path, remote: &str) -> Result<Vec<String>, Decline> {
    let (_, repo) = config_handle(git, directory)?;
    let config = repo.config().or_decline("the configuration cannot be read")?;
    let mut rules = config.entries(Some(r"^url\..*insteadof$")).or_decline("the configuration cannot be read")?;
    while let Some(rule) = rules.next() {
        let rule = rule.or_decline("the configuration cannot be read")?;
        if !rule.has_value() {
            return Err(Decline::new("a url.<base>.insteadOf setting has no value"));
        }
        std::str::from_utf8(rule.name_bytes()).or_decline("a url.<base>.insteadOf setting is not text")?;
        std::str::from_utf8(rule.value_bytes()).or_decline("a url.<base>.insteadOf setting is not text")?;
    }
    for key in [format!("remote.{remote}.url"), format!("remote.{remote}.pushurl")] {
        let mut entries = config.multivar(&key, None).or_decline("the configuration cannot be read")?;
        while let Some(entry) = entries.next() {
            let entry = entry.or_decline("the configuration cannot be read")?;
            if !entry.has_value() {
                return Err(Decline::new("a remote's URL has no value"));
            }
            std::str::from_utf8(entry.value_bytes()).or_decline("a remote's URL is not text")?;
        }
    }
    Ok(crate::network_native::remote_addresses(&config, remote, true))
}

/// The values of `branch.<name>.merge` in the order Git reads them: the system and global files before the local one,
/// each in file order (libgit2 answers with the last value of the highest level, or lists the levels the other way
/// round).
pub(crate) fn merge_values(config: &git2::Config, branch: &str) -> Vec<String> {
    let mut found: Vec<(i32, String)> = Vec::new();
    if let Ok(mut entries) = config.multivar(&format!("branch.{branch}.merge"), None) {
        while let Some(Ok(entry)) = entries.next() {
            if !entry.has_value() {
                continue;
            }
            let Ok(value) = entry.value() else { continue };
            let level = entry.level();
            // `Highest` (-1) is the strongest, after the worktree and application files.
            let rank = if (level as i32) < 0 { i32::MAX } else { level as i32 };
            found.push((rank, value.to_string()));
        }
    }
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, value)| value).collect()
}

/// The branch `branch.<name>.merge` names, as Git uses it for tracking: the first value it reads.
pub(crate) fn first_merge(config: &git2::Config, branch: &str) -> Option<String> {
    merge_values(config, branch).into_iter().next()
}

/// The tracking reference of the local branch `head_ref` (`refs/heads/<name>`), as `git rev-parse @{upstream}` says:
/// libgit2's answer, unless `branch.<name>.merge` has several values, of which Git uses the first.
pub(crate) fn tracking_reference(
    repo: &Repository,
    config: &git2::Config,
    head_ref: &str,
) -> Result<String, git2::Error> {
    let branch = head_ref.strip_prefix("refs/heads/");
    let merges = branch.map(|branch| merge_values(config, branch)).unwrap_or_default();
    if merges.len() < 2 {
        let name = repo.branch_upstream_name(head_ref)?;
        return Ok(name.as_str().unwrap_or_default().to_string());
    }
    let branch = branch.unwrap_or_default();
    let merge = merges[0].clone();
    let remote = config.get_string(&format!("branch.{branch}.remote"))?;
    if remote == "." {
        return Ok(merge);
    }
    let remote = repo.find_remote(&remote)?;
    for spec in remote.refspecs() {
        if spec.direction() == git2::Direction::Fetch && spec.src_matches(&merge) {
            let name = spec.transform(&merge)?;
            return Ok(name.as_str().unwrap_or_default().to_string());
        }
    }
    Err(git2::Error::from_str("the remote has no fetch refspec for the branch"))
}

/// The upstream of `branch` as `for-each-ref` names it: `None` without one; the tracking reference is empty when no
/// fetch refspec of the remote maps the branch it follows.
pub(crate) fn upstream(
    git: &Git,
    directory: &Path,
    branch: &str,
) -> Result<Option<crate::revisions::Upstream>, Decline> {
    let (_, repo) = config_handle(git, directory)?;
    let config = repo.config().or_decline("the configuration cannot be read")?;
    // libgit2 loads the remote below, and ends the process on an address rule without a value
    crate::network_policy::check_values_present(&config).map_err(|error| Decline::new(error.to_string()))?;
    let text = |key: String| config.get_string(&key).ok();
    let (Some(remote), Some(merge)) = (text(format!("branch.{branch}.remote")), first_merge(&config, branch)) else {
        return Ok(None);
    };
    if remote.is_empty() || !merge.starts_with("refs/heads/") {
        return Ok(None);
    }
    if remote == "." {
        return Ok(Some(crate::revisions::Upstream { tracking_ref: merge.clone(), remote, remote_ref: merge }));
    }
    let reference = format!("refs/heads/{branch}");
    let tracking_ref = tracking_reference(&repo, &config, &reference).unwrap_or_default();
    Ok(Some(crate::revisions::Upstream { tracking_ref, remote, remote_ref: merge }))
}

/// `git rev-parse --verify --quiet <spec>^{commit}` in `directory`: Some(None) when it names no commit.
pub(crate) fn rev_parse_commit(git: &Git, directory: &Path, name: &str) -> Result<Option<String>, Decline> {
    let (location, repo) = config_handle(git, directory)?;
    if !can_read_objects(&repo, &location, true) {
        return Err(Decline::new(
            "the repository has replace refs or grafts, which libgit2 does not apply as Git does",
        ));
    }
    Ok(repo
        .revparse_single(&format!("{name}^{{commit}}"))
        .ok()
        .and_then(|o| o.peel_to_commit().ok())
        .map(|c| c.id().to_string()))
}

/// The commits of `local...remote` on each side, counted up to `limit + 1` (`git rev-list --left-right`).
pub(crate) fn divergence(
    git: &Git,
    directory: &Path,
    local: &str,
    remote: &str,
    limit: usize,
) -> Result<(usize, usize), Decline> {
    let (location, repo) = config_handle(git, directory)?;
    if !can_read_objects(&repo, &location, true) {
        return Err(Decline::new(
            "the repository has replace refs or grafts, which libgit2 does not apply as Git does",
        ));
    }
    let ids = format_of(&repo)?;
    let local = ids.parse(local).or_decline("a commit ID is not valid")?;
    let remote = ids.parse(remote).or_decline("a commit ID is not valid")?;
    let count = |tip: Oid, hidden: Oid| -> Result<usize, Decline> {
        let mut walk = repo.revwalk().or_decline("the commits could not be walked")?;
        walk.push(tip).or_decline("a commit cannot be found")?;
        walk.hide(hidden).or_decline("a commit cannot be found")?;
        Ok(walk.take(limit + 1).count())
    };
    Ok((count(local, remote)?, count(remote, local)?))
}

/// The object directory the commit reads open (for tests of this module).
#[allow(dead_code)]
pub(crate) fn directory_of(location: &RepositoryLocation) -> std::path::PathBuf {
    object_directory(location)
}

// ---------------------------------------------------------------------------------------------------------------
// Line staging

/// `git check-attr filter diff -- <path>` and `git config diff.<driver>.textconv`: why the lines of `path` cannot be
/// staged one by one, or None.
pub(crate) fn line_staging_blocker(git: &Git, worktree: &Path, path: &str) -> Result<Option<String>, Decline> {
    use crate::native_patch::attributes::{Attributes, Git2Index, IndexFallback, Setting, Sources};
    let (_, repo) = config_handle(git, worktree)?;
    let config = repo.config().or_decline("the configuration cannot be read")?;
    let locations = git.standard_attribute_locations()?;
    let workdir = repo.workdir().or_decline("the repository has no working folder")?.to_path_buf();
    let info = Some(repo.commondir().join("info").join("attributes"));
    let attributes =
        Attributes::new(Sources::new(&config, locations.system, locations.xdg, info, workdir, IndexFallback::Use)?);
    let resolved = attributes.resolve(path, &Git2Index(&repo))?;
    let name = path.rfind('/').map_or(path, |slash| &path[slash + 1..]);
    let named = |value: &str| !matches!(value, "unspecified" | "unset" | "set" | "");
    if let Setting::Value(value) = resolved.get("filter")
        && named(&value)
    {
        return Ok(Some(format!(
            "Lines of {name} can't be staged one by one: Git runs the “{value}” filter on it. Stage the whole file."
        )));
    }
    if let Setting::Value(value) = resolved.get("diff")
        && named(&value)
    {
        let converts = config.get_string(&format!("diff.{value}.textconv")).is_ok_and(|text| !text.trim().is_empty());
        if converts {
            return Ok(Some(format!(
                "Lines of {name} can't be staged one by one: Git converts it with the “{value}” diff driver. Stage the \
                 whole file."
            )));
        }
    }
    Ok(None)
}
