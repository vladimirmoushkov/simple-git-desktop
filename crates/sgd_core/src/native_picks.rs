//! Reads around a rewrite: the cherry-pick in progress, the commits a branch lacks (cherry-pick's
//! "missing" marks), full commit messages, a remote's URL, a branch's upstream and push URL, and the attribute check of
//! line staging. Each is answered with libgit2 and the engine's own parsers where it is provably what Git answers, and
//! is `Unsupported` with its reason where it is not.
//!
//! Equivalence: `tests/native_picks.rs` compares each with Git on generated repositories.

use crate::Git;
use crate::cancel::Cancel;
use crate::errors::{Decline, OrDecline};
use crate::model::*;
use crate::native::{
    RangeExclude, TreeDelta, charset_of, commit_record, date_zulu, decode_text, object_directory, objects_or_why,
    walk_order,
};
use crate::native_diff_drivers::ContentRule;
use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, ReadOrder, Setting, Sources};
use crate::native_patch::{DEFAULT_BIG_FILE_THRESHOLD, big_file_threshold, git_treats_as_binary};
use crate::object_id::{FileDigest, Format, IdSet};
use crate::same_change::{ChangeDigest, Side};
use crate::tree_deltas::{Folders, tree_deltas_from};
use anyhow::Result;
use git2::{ObjectType, Odb, OdbObject, Oid, Repository};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A handle for reading commits of the checkout `location` (HEAD is the checkout's own), or why not: a replaced or
/// grafted commit, or a handle opened somewhere else.
fn commit_handle<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
) -> Result<(crate::native::Lease<'a>, Option<bool>), Decline> {
    git.standard_attribute_files_reason()?;
    let zulu = date_zulu().or_decline("the way this Git prints dates is not known")?;
    let lease =
        git.engine().open(git, location.command_directory(), location).or_decline("the repository cannot be opened")?;
    refuse_replaced(lease.repository(), location)?;
    Ok((lease, zulu))
}

fn refuse_replaced(repo: &Repository, location: &RepositoryLocation) -> Result<(), Decline> {
    objects_or_why(repo, location, true).map_err(|why| {
        Decline::new(why.unwrap_or_else(|| {
            "the repository has replace refs or grafts, which libgit2 does not apply as Git does".to_string()
        }))
    })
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
        let commit = ids.parse(id).ok().and_then(|id| repo.find_commit(id).ok());
        found.push(commit.as_ref().map(text_of).transpose()?);
    }
    Ok(found)
}

/// As [`read_messages`], for one commit of the repository that a write has open.
pub(crate) fn message_of(
    git: &Git,
    repo: &Repository,
    location: &RepositoryLocation,
    commit: &git2::Commit<'_>,
) -> Result<String, Decline> {
    git.standard_attribute_files_reason()?;
    refuse_replaced(repo, location)?;
    text_of(commit)
}

fn text_of(commit: &git2::Commit<'_>) -> Result<String, Decline> {
    const UNKNOWN: &str = "a commit message is in a character set that is not converted";
    let charset = charset_of(commit).or_decline(UNKNOWN)?;
    let text = decode_text(charset, commit.message_bytes()).or_decline(UNKNOWN)?;
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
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

/// What a commit changes against its first parent.
struct Change {
    /// The names of the files, each with what happened to it: two commits that differ here are not the same change, and no text
    /// has to be read for it.
    names: Vec<u8>,
    /// A digest of the modes and ids of these files, before and after: two commits that have this in common, too, are the same
    /// change, whatever the files are, and no text has to be read for it either. Git 2.56.1 was asked for each kind of file, and
    /// for commits that change nothing: two of those are the same change as well.
    ids: FileDigest,
}

/// The files that a commit changes against its first parent.
fn changed_files(
    repo: &Repository,
    folders: &Folders<'_>,
    commit: &git2::Commit<'_>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, Decline> {
    let before = commit.parent(0).ok().map(|parent| parent.tree_id());
    tree_deltas_from(repo, folders, before, commit.tree_id(), stop).or_decline("a commit's changes cannot be read")
}

/// None for a merge: it is never the same as another commit, not even as a merge with the same change (Git 2.56.1 was asked).
fn change_of(
    repo: &Repository,
    folders: &Folders<'_>,
    commit: &git2::Commit<'_>,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Change>, Decline> {
    if commit.parent_count() > 1 {
        return Ok(None);
    }
    let changed = changed_files(repo, folders, commit, stop)?;
    let mut ids = Vec::new();
    let name = |mut file: TreeDelta| {
        for side in [file.old, file.new] {
            // (a file that is not there has no mode, and its id is left out)
            let (id, mode) = side.map_or((None, 0), |(id, mode)| (Some(id), mode));
            ids.extend_from_slice(&mode.to_be_bytes());
            ids.extend_from_slice(id.as_ref().map_or(&[], |id| id.as_bytes()));
        }
        file.path.push(match file.status {
            git2::Delta::Added => b'A',
            git2::Delta::Deleted => b'D',
            git2::Delta::Typechange => b'T',
            _ => b'M',
        });
        file.path
    };
    let names: Vec<Vec<u8>> = changed.into_iter().map(name).collect();
    Ok(Some(Change { names: names.join(&0u8), ids: Format::Sha256.file_digest(&ids) }))
}

/// One comparison takes contents up to here, both together. The limit is there for the memory: libgit2 keeps a record of each
/// line beside the text. Cancel is heard only when a comparison has ended, and one of this size can take as long as Git's own:
/// less than a second as a rule, 40 s where the same few lines come again and again in any order.
const MOST_COMPARED: u64 = 256 << 20;
const MOST_LINES: usize = 4_000_000;
/// Above that, a content up to here is still read to see whether it is a text, one at a time.
const MOST_LOOKED_AT: u64 = 512 << 20;

const TOO_LARGE: &str = "a commit changes a file that is too large to be compared for this";

const SUBMODULE: u32 = 0o160000;

/// A file of a commit: its object and its mode. None where it is not there.
type InCommit = Option<(Oid, u32)>;

/// What is asked about the contents that commits change, for one question. [`ChangeDigest`] says what counts of them.
struct Contents<'r> {
    odb: &'r Odb<'r>,
    attributes: Attributes,
    /// `core.bigFileThreshold`: Git takes a larger file as a binary one.
    text_up_to: u64,
    /// What the attributes say of a file: several commits change the same ones.
    rules: RefCell<HashMap<Vec<u8>, ContentRule>>,
}

impl<'r> Contents<'r> {
    fn of(git: &Git, location: &RepositoryLocation, config: &git2::Config, odb: &'r Odb<'r>) -> Result<Self, Decline> {
        let outside = git.standard_attribute_locations()?;
        let info = Some(location.common_directory.join("info").join("attributes"));
        let checkout = location.worktree_path.clone();
        let order = if checkout.is_some() { ReadOrder::FileThenIndex } else { ReadOrder::Nowhere };
        let (folder, fallback) = (checkout.unwrap_or_default(), IndexFallback::DeclineWhenNeeded);
        let sources = Sources::new(config, outside.system, outside.xdg, info, folder, fallback)?;
        Ok(Contents {
            odb,
            attributes: Attributes::new(sources.with_order(order)),
            text_up_to: big_file_threshold(config)?.unwrap_or(DEFAULT_BIG_FILE_THRESHOLD),
            rules: RefCell::default(),
        })
    }

    /// Whether the attributes make a file a text or a binary one. Neither the `binary` setting of a driver counts for this
    /// question nor a `.gitattributes` that is only in the index (Git 2.56.1 was asked for both).
    fn rule(&self, path: &[u8]) -> Result<ContentRule, Decline> {
        if let Some(rule) = self.rules.borrow().get(path) {
            return Ok(*rule);
        }
        let rule = match self.attributes.resolve_bytes(path, &NoIndex)?.get("diff") {
            Setting::Set => ContentRule::Text,
            Setting::Unset => ContentRule::Binary,
            Setting::Value(_) | Setting::Unspecified => ContentRule::Look,
        };
        self.rules.borrow_mut().insert(path.to_vec(), rule);
        Ok(rule)
    }

    /// Adds a file that a commit changes. Each side says for itself whether it is a text; where one is not, both count by
    /// their ids.
    fn add(
        &self,
        to: &mut ChangeDigest,
        path: &[u8],
        (old, new): (InCommit, InCommit),
        is_over: &dyn Fn() -> bool,
    ) -> Result<(), Decline> {
        const UNREADABLE: &str = "a file that a commit changes cannot be read";
        fn by_id(side: &InCommit) -> Side<'_> {
            side.as_ref().map_or(Side::Absent, |(id, mode)| Side::Id { mode: *mode, id: id.as_bytes() })
        }
        let as_binary = |to: &mut ChangeDigest| to.add(path, by_id(&old), by_id(&new), &|_, _, _| Ok(()));
        // (a submodule has no content here, and a link no attributes)
        let mut asked: Vec<(Oid, ContentRule)> = Vec::new();
        for (id, mode) in [old, new].into_iter().flatten() {
            match mode & 0o170000 {
                SUBMODULE => {}
                0o100000 => asked.push((id, self.rule(path)?)),
                _ => asked.push((id, ContentRule::Look)),
            }
        }
        asked.dedup();
        if asked.is_empty() || asked.iter().any(|(_, rule)| *rule == ContentRule::Binary) {
            return as_binary(to);
        }
        let mut sizes = Vec::new();
        for (id, rule) in &asked {
            let size = self.odb.read_header(*id).or_decline(UNREADABLE)?.0 as u64;
            if *rule == ContentRule::Look && size > self.text_up_to {
                return as_binary(to);
            }
            sizes.push(size);
        }
        let is_compared = sizes.iter().sum::<u64>() <= MOST_COMPARED;
        // (with the look whether a content is what its name says: a commit is left out of the list by it)
        let read =
            |id: Oid| self.odb.read(id).ok().filter(|object| object.kind() == ObjectType::Blob).or_decline(UNREADABLE);
        let mut contents: Vec<OdbObject<'_>> = Vec::new();
        for ((id, rule), size) in asked.into_iter().zip(sizes) {
            let is_looked_at = rule == ContentRule::Look && size <= MOST_LOOKED_AT;
            if !is_compared && !is_looked_at {
                continue;
            }
            let content = read(id)?;
            if rule == ContentRule::Look && git_treats_as_binary(content.data()) {
                return as_binary(to);
            }
            // (those that are too large to be compared are only looked at, one at a time)
            if is_compared {
                contents.push(content);
            }
        }
        let (Some(first), Some(last)) = (contents.first(), contents.last()) else {
            return Err(Decline::new(TOO_LARGE));
        };
        fn text<'s>(side: &'s InCommit, content: &'s OdbObject<'_>) -> Side<'s> {
            match side {
                Some((_, mode)) if *mode != SUBMODULE => Side::Text { mode: *mode, bytes: content.data() },
                _ => by_id(side),
            }
        }
        to.add(path, text(&old, first), text(&new, last), &|old, new, each| pieces(old, new, each, is_over))
    }
}

/// The lines of a comparison with three lines around each change, cut as Git cuts them for this question: Myers' algorithm
/// without the indent heuristic, whatever the settings say (`tests/native_same_change.rs` has 3,000 pairs beside Git). Where one
/// of the two is empty, all lines of the other.
fn pieces(old: &[u8], new: &[u8], each: &mut dyn FnMut(u8, &[u8]), is_over: &dyn Fn() -> bool) -> Result<(), Decline> {
    const FAILED: &str = "a file that a commit changes cannot be compared";
    if old == new {
        return Ok(());
    }
    if old.is_empty() || new.is_empty() {
        let (mark, text) = if new.is_empty() { (b'-', old) } else { (b'+', new) };
        for (number, line) in text.split_inclusive(|byte| *byte == b'\n').enumerate() {
            if number % 1_000 == 0 && is_over() {
                return Err(Decline::new("cancelled"));
            }
            each(mark, line);
        }
        return Ok(());
    }
    let lines = || old.iter().chain(new).filter(|byte| **byte == b'\n').count();
    if old.len() + new.len() > MOST_LINES && lines() > MOST_LINES {
        return Err(Decline::new(TOO_LARGE));
    }
    let mut options = git2::DiffOptions::new();
    // (whether it is a text was asked before)
    options.context_lines(3).interhunk_lines(0).force_text(true).skip_buffer_ids(true);
    let patch = git2::Patch::from_buffers(old, None, new, None, Some(&mut options)).or_decline(FAILED)?;
    for hunk in 0..patch.num_hunks() {
        for line in 0..patch.num_lines_in_hunk(hunk).or_decline(FAILED)? {
            let line = patch.line_in_hunk(hunk, line).or_decline(FAILED)?;
            // (the others say that a last line has no line break)
            if let mark @ ('+' | '-' | ' ') = line.origin() {
                each(mark as u8, line.content());
            }
        }
    }
    Ok(())
}

/// What `commit` changes, with its contents: two commits with the same digest are the same change. Its folders were read for its
/// [`Change`] and are at hand.
fn digest_of(
    repo: &Repository,
    folders: &Folders<'_>,
    contents: &Contents<'_>,
    commit: &git2::Commit<'_>,
    is_over: &dyn Fn() -> bool,
    // id-lint: the digest of a change
) -> Result<[u8; 32], Decline> {
    let mut digest = ChangeDigest::new();
    for file in changed_files(repo, folders, commit, is_over)? {
        if is_over() {
            return Err(Decline::new("cancelled"));
        }
        contents.add(&mut digest, &file.path, (file.old, file.new), is_over)?;
    }
    Ok(digest.finish())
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
    let is_over = || cancel.is_cancelled();
    let stop = || if is_over() { Err(Decline::new("cancelled")) } else { Ok(()) };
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
    // Most right commits have no left twin; the names of the files a commit changes rule that out without reading any text.
    // And most that have one changed the same content into the same: no text is read for these either. What is left is compared
    // by what is in the files.
    let mut equal = IdSet::new();
    if !left.is_empty() {
        let odb = repo.odb().or_decline("the objects cannot be read")?;
        let folders = Folders::of_one_question(&odb);
        let mut on_the_right: HashMap<Vec<u8>, Vec<(Oid, FileDigest)>> = HashMap::new();
        for id in &right {
            stop()?;
            let commit = repo.find_commit(*id).or_decline("a commit cannot be read")?;
            if let Some(change) = change_of(repo, &folders, &commit, &is_over)? {
                on_the_right.entry(change.names).or_default().push((*id, change.ids));
            }
        }
        // (each with its names)
        let mut matching_left: Vec<(Oid, &[u8])> = Vec::new();
        for id in &left {
            stop()?;
            let commit = repo.find_commit(*id).or_decline("a commit cannot be read")?;
            if let Some(change) = change_of(repo, &folders, &commit, &is_over)?
                && let Some((names, twins)) = on_the_right.get_key_value(&change.names)
            {
                for (id, _) in twins.iter().filter(|(_, ids)| *ids == change.ids) {
                    equal.insert(*id);
                }
                matching_left.push((*id, names));
            }
        }
        // (the commits of both sides for which names and ids say nothing)
        let others = |names: &[u8]| on_the_right[names].iter().map(|(id, _)| *id).filter(|id| !equal.contains(id));
        matching_left.retain(|(_, names)| others(names).next().is_some());
        let mut listed: HashSet<&[u8]> = HashSet::new();
        let groups = matching_left.iter().map(|(_, names)| *names).filter(|names| listed.insert(names));
        let candidates: Vec<Oid> = groups.flat_map(others).collect();
        if !candidates.is_empty() {
            let config = repo.config().or_decline("the configuration cannot be read")?;
            let contents = Contents::of(git, location, &config, &odb)?;
            let digest = |id: Oid| {
                stop()?;
                let commit = repo.find_commit(id).or_decline("a commit cannot be read")?;
                digest_of(repo, &folders, &contents, &commit, &is_over)
            };
            let on_the_left = matching_left.iter().map(|(id, _)| digest(*id)).collect::<Result<HashSet<_>, _>>()?;
            for id in candidates {
                if on_the_left.contains(&digest(id)?) {
                    equal.insert(id);
                }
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
/// Git applies them (`network_native::push_addresses`, which the engine's push follows too). A rule or an address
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
    crate::network_native::push_addresses(&config, remote).map_err(|error| Decline::new(error.to_string()))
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

/// The upstream of `branch` as `for-each-ref` names it: `None` without one; the tracking reference is empty when no
/// fetch refspec of the remote maps the branch it follows.
pub(crate) fn upstream(
    git: &Git,
    directory: &Path,
    branch: &str,
) -> Result<Option<crate::revisions::Upstream>, Decline> {
    let (_, repo) = config_handle(git, directory)?;
    let config = crate::config_value::as_they_are(&repo).or_decline("the configuration cannot be read")?;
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
    let ids = crate::object_id::Format::of(&repo).or_decline("the object format cannot be read")?;
    let followed = crate::native_write::remote_rules::Upstreams::of_one(&repo, &config, ids).of(branch);
    let tracking_ref = followed.map_err(|why| Decline::new(why.to_string()))?.unwrap_or_default();
    Ok(Some(crate::revisions::Upstream { tracking_ref, remote, remote_ref: merge }))
}

/// `git rev-parse --verify --quiet <spec>^{commit}` in `directory`: Some(None) when it names no commit.
pub(crate) fn rev_parse_commit(git: &Git, directory: &Path, name: &str) -> Result<Option<String>, Decline> {
    let (location, repo) = config_handle(git, directory)?;
    refuse_replaced(&repo, &location)?;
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
    refuse_replaced(&repo, &location)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{ObjectType, Odb};
    use std::collections::BTreeMap;

    /// (a fixed row of numbers: the same histories in every run)
    fn next(state: &mut u64, below: usize) -> usize {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((*state >> 33) % below as u64) as usize
    }

    /// Files by their paths: mode and object.
    type Files = BTreeMap<Vec<u8>, (u32, Oid)>;

    /// Stores the trees of `files`, whose paths begin with `prefix` here.
    fn tree_of(odb: &Odb<'_>, files: &Files, prefix: &[u8]) -> Oid {
        let mut lines: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        for (path, (mode, id)) in files.iter().filter(|(path, _)| path.starts_with(prefix)) {
            let rest = &path[prefix.len()..];
            // (Git sorts a folder as if its name ended with a slash)
            let (key, mode, id) = match rest.iter().position(|byte| *byte == b'/') {
                None => (rest.to_vec(), *mode, *id),
                Some(end) if lines.contains_key(&rest[..=end]) => continue,
                Some(end) => (rest[..=end].to_vec(), 0o40000, tree_of(odb, files, &path[..prefix.len() + end + 1])),
            };
            let name = key.strip_suffix(b"/").unwrap_or(&key);
            let line = [format!("{mode:o} ").as_bytes(), name, b"\0", id.as_bytes()].concat();
            lines.insert(key, line);
        }
        odb.write(ObjectType::Tree, &lines.into_values().collect::<Vec<_>>().concat()).unwrap()
    }

    /// Puts a file there; one that is in the place of its folder goes, and so does a folder in its own place.
    fn put(files: &mut Files, path: &[u8], entry: (u32, Oid)) {
        let is_above = |one: &[u8], other: &[u8]| other.strip_prefix(one).is_some_and(|rest| rest.starts_with(b"/"));
        files.retain(|other, _| !is_above(other, path) && !is_above(path, other));
        files.insert(path.to_vec(), entry);
    }

    fn commit(repo: &Repository, files: &Files, parents: &[Oid], number: usize) -> Oid {
        let time = git2::Time::new(1_700_000_000 + number as i64, 0);
        let who = git2::Signature::new("A", "a@example.com", &time).unwrap();
        let tree = repo.find_tree(tree_of(&repo.odb().unwrap(), files, b"")).unwrap();
        let parents: Vec<_> = parents.iter().map(|id| repo.find_commit(*id).unwrap()).collect();
        repo.commit(None, &who, &who, &format!("{number}"), &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
    }

    fn repositories(name: &str) -> (std::path::PathBuf, Vec<Repository>) {
        let folder = std::env::temp_dir().join(format!("sgd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let kinds = [git2::ObjectFormat::Sha1, git2::ObjectFormat::Sha256];
        let init = |(number, kind)| {
            let mut options = git2::RepositoryInitOptions::new();
            options.bare(true).object_format(kind);
            Repository::init_opts(folder.join(format!("{number}")), &options).unwrap()
        };
        (folder.clone(), kinds.into_iter().enumerate().map(init).collect())
    }

    /// What was compared before: every folder of both trees, a changed type as a deleted and an added file.
    fn names_from_whole_trees(repo: &Repository, commit: &git2::Commit<'_>) -> Option<Vec<u8>> {
        if commit.parent_count() > 1 {
            return None;
        }
        let parent = commit.parent(0).ok().map(|parent| parent.tree().unwrap());
        let diff = repo.diff_tree_to_tree(parent.as_ref(), Some(&commit.tree().unwrap()), None).unwrap();
        let mut names: Vec<Vec<u8>> = diff
            .deltas()
            .map(|delta| {
                let mut name = delta.new_file().path_bytes().or(delta.old_file().path_bytes()).unwrap().to_vec();
                name.push(match delta.status() {
                    git2::Delta::Added => b'A',
                    git2::Delta::Deleted => b'D',
                    _ => b'M',
                });
                name
            })
            .collect();
        names.sort();
        Some(names.join(&0u8))
    }

    /// The same comparison as a text of every mode and id.
    fn ids_from_whole_trees(repo: &Repository, commit: &git2::Commit<'_>) -> String {
        let parent = commit.parent(0).ok().map(|parent| parent.tree().unwrap());
        let diff = repo.diff_tree_to_tree(parent.as_ref(), Some(&commit.tree().unwrap()), None).unwrap();
        let side =
            |file: git2::DiffFile<'_>| format!("{:?} {:o} {}", file.path_bytes(), u32::from(file.mode()), file.id());
        let mut all: Vec<String> = diff
            .deltas()
            .map(|delta| format!("{:?} {} {}", delta.status(), side(delta.old_file()), side(delta.new_file())))
            .collect();
        all.sort();
        all.join("\n")
    }

    /// Names that are a file or a folder, names that mean something else to a pattern, and one that is no text.
    const NAMES: [&[u8]; 15] = [
        b"a",
        b"a/x",
        b"a/x/deep",
        b"a-b",
        b"star*",
        b"star-1",
        b"[ab]",
        b"b",
        b"blank ",
        b"folder/blank ",
        b"!not",
        b"#mark",
        b"back\\slash",
        b"folder/one",
        b"folder/\xff",
    ];

    /// Only the folders that differ are opened, and the answers are those of whole trees: which commits change files of the same
    /// names, and which of them from the same content to the same.
    #[test]
    fn a_commits_changes_are_those_of_whole_trees() {
        let (folder, repositories) = repositories("commit-changes");
        for repo in &repositories {
            let odb = repo.odb().unwrap();
            let mut state = 20_261_231_u64;
            let mut history: Vec<(Oid, Files)> = Vec::new();
            for number in 0..900 {
                let is_first = history.is_empty() || next(&mut state, 60) == 0;
                // (often an older commit: the same files are changed again from there)
                let back = 1 + next(&mut state, 12);
                let from = (!is_first).then(|| history[history.len().saturating_sub(back)].clone());
                let (mut parents, mut files) = from.map_or_else(Default::default, |(id, files)| (vec![id], files));
                if !is_first && next(&mut state, 25) == 0 {
                    parents.push(history[next(&mut state, history.len())].0);
                }
                for _ in 0..[0, 1, 1, 1, 1, 2, 2, 5][next(&mut state, 8)] {
                    let name = NAMES[next(&mut state, NAMES.len())];
                    let text = format!("one\ntwo\n{}\nfour\n", next(&mut state, 3));
                    let blob = |text: &[u8]| odb.write(ObjectType::Blob, text).unwrap();
                    match next(&mut state, 16) {
                        0..=2 => drop(files.remove(name)),
                        3 => put(&mut files, name, (0o100755, blob(text.as_bytes()))),
                        4 => put(&mut files, name, (0o120000, blob(b"b"))),
                        5 => {
                            let inside = history.first().map_or_else(|| blob(b""), |(id, _)| *id);
                            put(&mut files, name, (0o160000, inside));
                        }
                        6 => put(&mut files, name, (0o100644, blob(&[b"\0", text.as_bytes()].concat()))),
                        _ => put(&mut files, name, (0o100644, blob(text.as_bytes()))),
                    }
                }
                history.push((commit(repo, &files, &parents, number), files));
            }
            let mut twins: HashMap<Option<Vec<u8>>, Option<Vec<u8>>> = HashMap::new();
            let mut others = twins.clone();
            let (mut same, mut same_whole) = (HashMap::new(), HashMap::new());
            let folders = Folders::of_one_question(&odb);
            for (id, _) in &history {
                let commit = repo.find_commit(*id).unwrap();
                let change =
                    change_of(repo, &folders, &commit, &|| false).unwrap_or_else(|decline| panic!("{decline}"));
                if let Some(change) = &change {
                    // (the same change for the one way is the same for the other, in both directions)
                    let (ids, whole) =
                        ((change.names.clone(), change.ids.to_vec()), ids_from_whole_trees(repo, &commit));
                    assert_eq!(same.entry(ids.clone()).or_insert_with(|| whole.clone()), &whole, "{id}");
                    assert_eq!(same_whole.entry(whole).or_insert_with(|| ids.clone()), &ids, "{id}");
                }
                let now = change.map(|change| change.names);
                let before = names_from_whole_trees(repo, &commit);
                // (each name of the one way has one of the other, in both directions)
                assert_eq!(twins.entry(now.clone()).or_insert_with(|| before.clone()), &before, "{id}");
                assert_eq!(others.entry(before).or_insert_with(|| now.clone()), &now, "{id}");
            }
            assert!(twins.len() < history.len() - 100, "many change files of the same names: {}", twins.len());
            assert!(same.len() > twins.len() + 50, "and not all of these are the same change: {}", same.len());
            assert!(same.len() < history.len() - 50, "but some are: {}", same.len());
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
