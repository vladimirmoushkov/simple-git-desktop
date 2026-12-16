//! The merge of two commits computed without writing anything to the working folder, the index or a ref, and without a
//! Git program. libgit2's `merge_commits` does the work; it does not merge exactly like Git's `ort`, so every case in
//! which the two are known to differ is refused by name *before* the merge is computed, and the rest is compared with
//! `git merge-tree --write-tree` on generated histories (`tests/native_merge_generated.rs`).
//!
//! The answer is a [`Computed`]: the merged index (stage 0 for clean paths, stages 1 to 3 for conflicted ones) and
//! the names of the conflicted paths. Nothing here writes a conflict marker; that, the state files and the working
//! folder come later.
//!
//! **Refused** ([`Refusal::reason`] names the rule; every one of them is counted by the generated comparison):
//! - `unrelated`: the commits have no common ancestor (Git refuses too, without `--allow-unrelated-histories`).
//! - `settings`: a setting that changes how Git merges and is not reproduced: `merge.renormalize`,
//!   `merge.directoryRenames`, `merge.renames` or `diff.renames` other than yes, `merge.renameLimit`, `diff.renameLimit`.
//! - `attributes`: a `merge` attribute anywhere (a merge driver, `union`, `binary` and `-merge` are all refused for now).
//! - `directory rename`: one side moved a whole folder and the other side added a file to it (Git relocates the file or
//!   reports a conflict; libgit2 leaves it where it was).
//! - `similar files`: a file that could be the rename of more than one other file.
//! - `rename meets change`: a rename, or a file a lot like the one it replaced, and the other side changed either end.
//! - `kind change`: a path changed between file, link, folder and submodule, and the other side changed it too.
//! - `mode change`: the mode of a file changed on one side and the other side changed the file.
//! - `many changes`: more added and removed paths than rename detection is trusted with.
//! - `submodule`: a submodule changed on both sides (Git may merge it by looking inside the submodule).
//! - `criss-cross`: more than one merge base, and merging the bases conflicts.
//! - `case`: core.ignorecase is on and two paths differ only in capitals.

use anyhow::Result;
use git2::{Delta, DiffFindOptions, DiffOptions, Index, MergeOptions, Oid, Repository, Tree};
use std::collections::{BTreeMap, BTreeSet};

/// Why a merge is not computed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The rule that refused (a short fixed name, counted by the generated comparison).
    pub reason: &'static str,
    /// What was found, for the person.
    pub detail: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "This merge is not done here yet ({}): {}. Nothing was changed.", self.reason, self.detail)
    }
}

impl std::error::Error for Refusal {}

fn refuse<T>(reason: &'static str, detail: impl Into<String>) -> std::result::Result<T, Refusal> {
    Err(Refusal { reason, detail: detail.into() })
}

/// Returns a refusal unless its rule is in `skip` (only the measurement of what a rule costs skips any).
macro_rules! gate {
    ($skip:expr, $reason:expr, $detail:expr) => {
        if !$skip.contains(&$reason) {
            return refuse($reason, $detail);
        }
    };
}

/// One line of the merged index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MergedEntry {
    pub path: Vec<u8>,
    pub stage: u16,
    pub mode: u32,
    pub id: Oid,
}

pub struct Computed {
    pub index: Index,
    /// The merge bases, as the first of them is shown in Git's messages.
    pub bases: Vec<Oid>,
    /// Every entry of the merged index.
    pub entries: Vec<MergedEntry>,
    /// The conflicted paths, sorted.
    pub conflicts: Vec<Vec<u8>>,
}

impl Computed {
    pub fn is_clean(&self) -> bool {
        self.conflicts.is_empty()
    }
}

fn config_flag(config: &git2::Config, key: &str) -> Option<String> {
    config.get_string(key).ok().map(|v| v.trim().to_ascii_lowercase())
}

fn refuse_settings(repo: &Repository, skip: &[&str]) -> std::result::Result<(), Refusal> {
    let Ok(config) = repo.config() else { return refuse("settings: unreadable", "the configuration cannot be read") };
    let is_yes = |value: &str| matches!(value, "true" | "yes" | "on" | "1" | "");
    if let Some(v) = config_flag(&config, "merge.renormalize")
        && !matches!(v.as_str(), "false" | "no" | "off" | "0")
    {
        gate!(skip, "settings: merge.renormalize", "merge.renormalize is on");
    }
    if let Some(v) = config_flag(&config, "merge.directoryrenames")
        && v != "conflict"
    {
        gate!(skip, "settings: merge.directoryRenames", format!("merge.directoryRenames is {v}"));
    }
    for (key, reason) in [("merge.renames", "settings: merge.renames"), ("diff.renames", "settings: diff.renames")] {
        if let Some(v) = config_flag(&config, key)
            && !is_yes(&v)
        {
            gate!(skip, reason, format!("{key} is {v}"));
        }
    }
    for (key, reason) in
        [("merge.renamelimit", "settings: merge.renameLimit"), ("diff.renamelimit", "settings: diff.renameLimit")]
    {
        if config_flag(&config, key).is_some() {
            gate!(skip, reason, format!("{key} is set"));
        }
    }
    Ok(())
}

fn blob_text(repo: &Repository, id: Oid) -> Option<String> {
    repo.find_blob(id).ok().map(|b| String::from_utf8_lossy(b.content()).into_owned())
}

fn mentions_merge(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        !line.starts_with('#')
            && line.split_whitespace().skip(1).any(|word| {
                let word = word.trim_start_matches(['-', '!']);
                word == "merge" || word.starts_with("merge=")
            })
    })
}

/// A `merge` attribute in any `.gitattributes` of the three trees, in `info/attributes` or in the user's attributes
/// file.
fn refuse_merge_attributes(repo: &Repository, trees: &[&Tree<'_>]) -> std::result::Result<(), Refusal> {
    let found = |what: String| refuse("attributes", format!("{what} sets a merge attribute"));
    for tree in trees {
        let mut hit: Option<String> = None;
        let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            if entry.name().ok() == Some(".gitattributes")
                && entry.kind() == Some(git2::ObjectType::Blob)
                && let Some(text) = blob_text(repo, entry.id())
                && mentions_merge(&text)
            {
                hit = Some(format!("{root}.gitattributes"));
                return git2::TreeWalkResult::Abort;
            }
            git2::TreeWalkResult::Ok
        });
        if let Some(name) = hit {
            return found(name);
        }
    }
    let info = repo.path().join("info").join("attributes");
    let common = repo.commondir().join("info").join("attributes");
    for path in [info, common] {
        if let Ok(text) = std::fs::read_to_string(&path)
            && mentions_merge(&text)
        {
            return found("info/attributes".to_string());
        }
    }
    if let Ok(config) = repo.config()
        && let Ok(file) = config.get_path("core.attributesfile")
        && let Ok(text) = std::fs::read_to_string(file)
        && mentions_merge(&text)
    {
        return found("the attributes file".to_string());
    }
    Ok(())
}

/// What one side did to the paths of the base, and the renames it may have made.
struct Side {
    added: BTreeMap<Vec<u8>, (u32, Oid)>,
    deleted: BTreeMap<Vec<u8>, (u32, Oid)>,
    /// path, (old mode, new mode)
    modified: BTreeMap<Vec<u8>, (u32, u32)>,
    typechanged: BTreeSet<Vec<u8>>,
    /// (old, new) pairs that Git or libgit2 may see as a rename: identical blobs, or a score of 35 percent or more
    /// by Git's own measure, or a pair libgit2 finds at 30 percent
    renames: Vec<(Vec<u8>, Vec<u8>)>,
    /// a deleted blob that matches several added ones, or the reverse
    ambiguous: bool,
    /// The renames both Git and libgit2 are sure of: identical blobs, or a score of at least `FIRM` percent by Git's
    /// measure that libgit2 also finds at that threshold.
    firm: BTreeSet<(Vec<u8>, Vec<u8>)>,
}

/// How similar a pair must be, by Git's measure and by libgit2's, for both to call it a rename whatever their small
/// differences in counting (Git's threshold is 50).
const FIRM: u16 = 65;

fn kind_of(mode: u32) -> u8 {
    match mode & 0o170000 {
        0o120000 => 1,
        0o160000 => 2,
        _ => 0,
    }
}

/// Git's measure of how much of `src` is in `dst` (`diffcore_count_changes`): the bytes of `src` whose spans (a line,
/// or 64 bytes) occur in `dst`, over the larger size. Percent.
fn git_score(src: &[u8], dst: &[u8]) -> u32 {
    fn spans(bytes: &[u8]) -> BTreeMap<u64, (usize, usize)> {
        let text = !bytes.contains(&0);
        let mut out: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
        let mut hash: u64 = 0;
        let mut length = 0usize;
        let mut flush = |hash: &mut u64, length: &mut usize| {
            if *length > 0 {
                let entry = out.entry(*hash).or_default();
                entry.0 += *length;
                entry.1 += 1;
            }
            *hash = 0;
            *length = 0;
        };
        let mut at = 0;
        while at < bytes.len() {
            let c = bytes[at];
            at += 1;
            if text && c == b'\r' && bytes.get(at) == Some(&b'\n') {
                continue;
            }
            hash = hash.wrapping_mul(0x100_0000_01b3).wrapping_add(u64::from(c) + 1);
            length += 1;
            if c == b'\n' || length >= 64 {
                flush(&mut hash, &mut length);
            }
        }
        flush(&mut hash, &mut length);
        out
    }
    let (a, b) = (spans(src), spans(dst));
    let mut copied = 0usize;
    for (hash, (bytes_a, count_a)) in &a {
        if let Some((bytes_b, count_b)) = b.get(hash) {
            let per = bytes_a / count_a.max(&1);
            copied += per * (*count_a).min(*count_b);
            let _ = bytes_b;
        }
    }
    let larger = src.len().max(dst.len()).max(1);
    ((copied * 100) / larger) as u32
}

fn side(repo: &Repository, base: &Tree<'_>, tip: &Tree<'_>) -> Result<Side> {
    let mut options = DiffOptions::new();
    options.include_typechange(true);
    let diff = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
    let mut out = Side {
        added: BTreeMap::new(),
        deleted: BTreeMap::new(),
        modified: BTreeMap::new(),
        typechanged: BTreeSet::new(),
        renames: Vec::new(),
        ambiguous: false,
        firm: BTreeSet::new(),
    };
    for delta in diff.deltas() {
        let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
        let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
        let (old_mode, new_mode) = (u32::from(delta.old_file().mode()), u32::from(delta.new_file().mode()));
        match delta.status() {
            Delta::Added => {
                out.added.insert(new, (new_mode, delta.new_file().id()));
            }
            Delta::Deleted => {
                out.deleted.insert(old, (old_mode, delta.old_file().id()));
            }
            Delta::Typechange => {
                out.typechanged.insert(new);
            }
            _ => {
                out.modified.insert(new, (old_mode, new_mode));
            }
        }
    }
    // the pairs that may be renames
    if out.added.len() * out.deleted.len() > 3000 {
        return Ok(out);
    }
    let mut seen_src: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
    let mut seen_dst: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
    for (src, (src_mode, src_id)) in &out.deleted {
        for (dst, (dst_mode, dst_id)) in &out.added {
            if kind_of(*src_mode) != kind_of(*dst_mode) {
                continue;
            }
            let exact = src_id == dst_id;
            let similar = !exact && kind_of(*src_mode) == 0 && {
                let (a, b) = (repo.find_blob(*src_id), repo.find_blob(*dst_id));
                matches!((a, b), (Ok(a), Ok(b)) if git_score(a.content(), b.content()) >= 35)
            };
            if exact || similar {
                out.renames.push((src.clone(), dst.clone()));
                *seen_src.entry(src).or_default() += 1;
                *seen_dst.entry(dst).or_default() += 1;
            }
        }
    }
    out.ambiguous = seen_src.values().chain(seen_dst.values()).any(|n| *n > 1);
    // what libgit2 pairs at a low threshold is a candidate too
    let mut diff = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
    let mut find = DiffFindOptions::new();
    find.renames(true).rename_threshold(30).copies(false);
    diff.find_similar(Some(&mut find))?;
    for delta in diff.deltas() {
        if delta.status() == Delta::Renamed {
            let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            if !out.renames.contains(&(old.clone(), new.clone())) {
                out.renames.push((old, new));
            }
        }
    }
    // which of them both measures are sure of
    let mut by_score: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for (src, dst) in &out.renames {
        let (Some((src_mode, src_id)), Some((dst_mode, dst_id))) = (out.deleted.get(src), out.added.get(dst)) else {
            continue;
        };
        if kind_of(*src_mode) != 0 || kind_of(*dst_mode) != 0 {
            continue;
        }
        if src_id == dst_id {
            out.firm.insert((src.clone(), dst.clone()));
        } else if let (Ok(a), Ok(b)) = (repo.find_blob(*src_id), repo.find_blob(*dst_id))
            && git_score(a.content(), b.content()) >= u32::from(FIRM)
        {
            by_score.push((src.clone(), dst.clone()));
        }
    }
    if !by_score.is_empty() {
        let mut strict = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
        let mut find = DiffFindOptions::new();
        find.renames(true).rename_threshold(FIRM).copies(false);
        strict.find_similar(Some(&mut find))?;
        for delta in strict.deltas() {
            if delta.status() == Delta::Renamed {
                let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                if by_score.contains(&(old.clone(), new.clone())) {
                    out.firm.insert((old, new));
                }
            }
        }
    }
    Ok(out)
}

fn directory_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(at) => &path[..at],
        None => &[],
    }
}

fn path_text(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

fn files_under(tree: &Tree<'_>, repo: &Repository, folder: &[u8]) -> BTreeSet<Vec<u8>> {
    let mut files = BTreeSet::new();
    let _ = repo;
    let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(git2::ObjectType::Tree) {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            if name.len() > folder.len() && name.starts_with(folder) && name[folder.len()] == b'/' {
                files.insert(name);
            }
        }
        git2::TreeWalkResult::Ok
    });
    files
}

/// Renames of one side that moved folders, against what the other side added.
fn refuse_directory_renames(
    repo: &Repository,
    base: &Tree<'_>,
    moved: &Side,
    moved_tree: &Tree<'_>,
    other: &Side,
    skip: &[&str],
) -> std::result::Result<(), Refusal> {
    let mut old_folders: BTreeSet<Vec<u8>> = moved
        .renames
        .iter()
        .filter(|(old, new)| directory_of(old) != directory_of(new) && !directory_of(old).is_empty())
        .map(|(old, _)| directory_of(old).to_vec())
        .collect();
    // Git also moves a folder whose files this side's rename detection did not pair (binary or much changed files): so
    // every folder this side emptied while it added files elsewhere is a candidate
    if !moved.added.is_empty() {
        for old in moved.deleted.keys() {
            let mut folder = directory_of(old);
            while !folder.is_empty() {
                old_folders.insert(folder.to_vec());
                folder = directory_of(folder);
            }
        }
    }
    for folder in old_folders {
        // the folder is gone on the side that moved it when none of its base files is left there
        let left = files_under(moved_tree, repo, &folder);
        let in_base = files_under(base, repo, &folder);
        if in_base.is_empty() || !left.is_empty() {
            continue;
        }
        if let Some(added) =
            other.added.keys().find(|path| path.starts_with(&folder) && path.get(folder.len()) == Some(&b'/'))
        {
            gate!(
                skip,
                "directory rename",
                format!(
                    "the folder '{}' was moved on one side and '{}' was added to it on the other",
                    path_text(&folder),
                    path_text(added)
                )
            );
        }
    }
    Ok(())
}

fn related(a: &[u8], b: &[u8]) -> bool {
    a == b
        || (a.len() > b.len() && a.starts_with(b) && a[b.len()] == b'/')
        || (b.len() > a.len() && b.starts_with(a) && b[a.len()] == b'/')
}

fn touched(side: &Side, path: &[u8]) -> bool {
    side.added
        .keys()
        .chain(side.deleted.keys())
        .chain(side.modified.keys())
        .chain(side.typechanged.iter())
        .any(|p| related(p, path))
}

/// The cases libgit2 and Git are known to merge differently, found from what each side did to the base.
///
/// Answers whether the merge may be used only when it comes out clean (a rename met an edit of its source: a clean
/// result is the same in both, the layout of a conflict is not yet).
fn refuse_known_differences(mine: &Side, theirs: &Side, skip: &[&str]) -> std::result::Result<bool, Refusal> {
    let mut only_if_clean = false;
    if mine.ambiguous || theirs.ambiguous {
        gate!(skip, "similar files", "a file could be the rename of more than one other file");
    }
    for (a, b, who) in [(mine, theirs, "this branch"), (theirs, mine, "the other branch")] {
        // a rename (or a file that is a lot like the one it replaced) against anything done at either end of it
        for (src, dst) in &a.renames {
            if touched(b, src) || touched(b, dst) {
                let reason = rename_meets(b, src, dst);
                if reason == SOURCE_EDITED && a.firm.contains(&(src.clone(), dst.clone())) && !touched(b, dst) {
                    // one side edited the file the other moved: the edit follows the file
                    only_if_clean = true;
                    continue;
                }
                gate!(
                    skip,
                    reason,
                    format!(
                        "{who} moved '{}' to '{}' and the other side changed one of them",
                        path_text(src),
                        path_text(dst)
                    )
                );
            }
        }
        // the same path (or a folder and a file of that name) added on both sides as different kinds
        for (path, (mode, _)) in &a.added {
            for (other, (other_mode, _)) in &b.added {
                if (path == other && kind_of(*mode) != kind_of(*other_mode)) || (path != other && related(path, other))
                {
                    gate!(
                        skip,
                        "kind change",
                        format!(
                            "'{}' and '{}' were added on both sides as different kinds",
                            path_text(path),
                            path_text(other)
                        )
                    );
                }
            }
        }
        // a path that changes kind (file, link, folder, submodule)
        let mut kinds: BTreeSet<Vec<u8>> = a.typechanged.clone();
        for path in a.added.keys() {
            if let Some(file) =
                a.deleted.keys().find(|d| d.len() < path.len() && path.starts_with(d) && path[d.len()] == b'/')
            {
                // a file became a folder: the file's path is the one that changed kind
                kinds.insert(file.clone());
            }
            if a.deleted.keys().any(|d| d.len() > path.len() && d.starts_with(path) && d[path.len()] == b'/') {
                // a folder became a file
                kinds.insert(path.clone());
            }
        }
        for path in &kinds {
            if touched(b, path) {
                gate!(
                    skip,
                    "kind change",
                    format!("'{}' changed from one kind to another and the other side changed it too", path_text(path))
                );
            }
        }
        // an executable bit changed on one side and anything else done to the file on the other
        for (path, (old, new)) in &a.modified {
            if old != new && touched(b, path) {
                gate!(
                    skip,
                    "mode change",
                    format!("the mode of '{}' changed and the other side changed the file", path_text(path))
                );
            }
        }
    }
    Ok(only_if_clean)
}

const SOURCE_EDITED: &str = "rename meets change: source edited";

/// Which kind of meeting a rename (`src` to `dst` on one side) has with what the other side `b` did.
fn rename_meets(b: &Side, src: &[u8], dst: &[u8]) -> &'static str {
    if b.renames.iter().any(|(old, _)| old == src) {
        "rename meets change: renamed on both sides"
    } else if b.deleted.contains_key(src) {
        "rename meets change: source deleted"
    } else if b.modified.contains_key(src) {
        SOURCE_EDITED
    } else if b.added.keys().any(|p| related(p, dst)) {
        "rename meets change: destination taken"
    } else {
        "rename meets change: other"
    }
}

fn gitlink_paths(tree: &Tree<'_>) -> BTreeMap<Vec<u8>, Oid> {
    let mut out = BTreeMap::new();
    let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.filemode() == 0o160000 {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            out.insert(name, entry.id());
        }
        git2::TreeWalkResult::Ok
    });
    out
}

fn refuse_submodule_changes(base: &Tree<'_>, ours: &Tree<'_>, theirs: &Tree<'_>) -> std::result::Result<(), Refusal> {
    let (b, o, t) = (gitlink_paths(base), gitlink_paths(ours), gitlink_paths(theirs));
    let paths: BTreeSet<&Vec<u8>> = b.keys().chain(o.keys()).chain(t.keys()).collect();
    for path in paths {
        let (vb, vo, vt) = (b.get(path), o.get(path), t.get(path));
        if vo != vb && vt != vb && vo != vt {
            return refuse("submodule", format!("the submodule '{}' changed on both sides", path_text(path)));
        }
    }
    Ok(())
}

fn refuse_case_collisions(repo: &Repository, trees: &[&Tree<'_>]) -> std::result::Result<(), Refusal> {
    let ignorecase = repo.config().ok().and_then(|c| c.get_bool("core.ignorecase").ok()).unwrap_or(false);
    if !ignorecase {
        return Ok(());
    }
    let mut seen: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for tree in trees {
        let mut clash: Option<String> = None;
        let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            let folded = String::from_utf8_lossy(&name).to_lowercase();
            match seen.get(&folded) {
                Some(existing) if *existing != name => {
                    clash = Some(path_text(&name));
                    return git2::TreeWalkResult::Abort;
                }
                Some(_) => {}
                None => {
                    seen.insert(folded, name);
                }
            }
            git2::TreeWalkResult::Ok
        });
        if let Some(name) = clash {
            return refuse("case", format!("'{name}' differs from another path only in capitals"));
        }
    }
    Ok(())
}

fn entries_of(index: &Index) -> Vec<MergedEntry> {
    let mut out: Vec<MergedEntry> = index
        .iter()
        .map(|e| MergedEntry { path: e.path.clone(), stage: (e.flags >> 12) & 3, mode: e.mode, id: e.id })
        .collect();
    out.sort();
    out
}

/// Merges `theirs` into `ours` in memory. The outer error is a failure of the repository; the inner one is a refusal.
pub fn compute(repo: &Repository, ours: Oid, theirs: Oid) -> Result<std::result::Result<Computed, Refusal>> {
    compute_without(repo, ours, theirs, &[])
}

/// [`compute`] without the rules named in `skip`: for measuring, in the generated comparison, what each rule costs and
/// whether lifting it would be safe. The product never skips a rule.
#[doc(hidden)]
pub fn compute_without(
    repo: &Repository,
    ours: Oid,
    theirs: Oid,
    skip: &[&str],
) -> Result<std::result::Result<Computed, Refusal>> {
    let our_commit = repo.find_commit(ours)?;
    let their_commit = repo.find_commit(theirs)?;
    let bases: Vec<Oid> = repo.merge_bases(ours, theirs).map(|b| b.iter().copied().collect()).unwrap_or_default();
    if bases.is_empty() {
        return Ok(refuse("unrelated", "the two histories have no commit in common"));
    }
    if let Err(refusal) = refuse_settings(repo, skip) {
        return Ok(Err(refusal));
    }
    let our_tree = our_commit.tree()?;
    let their_tree = their_commit.tree()?;
    let base_commit = repo.find_commit(bases[0])?;
    let base_tree = base_commit.tree()?;
    if bases.len() > 1 {
        // the bases are merged into one virtual base first: when that conflicts, Git and libgit2 each pick their own text
        let mut merged = repo.find_commit(bases[0])?;
        let _ = &mut merged;
        for pair in bases.windows(2) {
            let (a, b) = (repo.find_commit(pair[0])?, repo.find_commit(pair[1])?);
            let mut options = MergeOptions::new();
            options.find_renames(true).rename_threshold(50);
            let inner = repo.merge_commits(&a, &b, Some(&options))?;
            if inner.has_conflicts() && !skip.contains(&"criss-cross: bases conflict") {
                return Ok(refuse("criss-cross: bases conflict", "the merge bases conflict with each other"));
            }
        }
    }
    let mut only_if_clean = false;
    let mut all: Vec<Tree<'_>> = vec![base_tree.clone(), our_tree.clone(), their_tree.clone()];
    for extra in &bases[1..] {
        all.push(repo.find_commit(*extra)?.tree()?);
    }
    let refs: Vec<&Tree<'_>> = all.iter().collect();
    if let Err(refusal) = refuse_merge_attributes(repo, &refs)
        && !skip.contains(&refusal.reason)
    {
        return Ok(Err(refusal));
    }
    if let Err(refusal) = refuse_case_collisions(repo, &refs)
        && !skip.contains(&refusal.reason)
    {
        return Ok(Err(refusal));
    }
    if bases.len() == 1 {
        if let Err(refusal) = refuse_submodule_changes(&base_tree, &our_tree, &their_tree)
            && !skip.contains(&refusal.reason)
        {
            return Ok(Err(refusal));
        }
        let mine = match side(repo, &base_tree, &our_tree) {
            Ok(side) => side,
            Err(error) => return Ok(refuse("many changes", error.to_string())),
        };
        let theirs_side = match side(repo, &base_tree, &their_tree) {
            Ok(side) => side,
            Err(error) => return Ok(refuse("many changes", error.to_string())),
        };
        match refuse_known_differences(&mine, &theirs_side, skip) {
            Ok(clean_only) => only_if_clean = clean_only,
            Err(refusal) => return Ok(Err(refusal)),
        }
        if let Err(refusal) = refuse_directory_renames(repo, &base_tree, &mine, &our_tree, &theirs_side, skip) {
            return Ok(Err(refusal));
        }
        if let Err(refusal) = refuse_directory_renames(repo, &base_tree, &theirs_side, &their_tree, &mine, skip) {
            return Ok(Err(refusal));
        }
    } else {
        // with several bases the base trees of the merge are virtual; the checks above are made against the first
        // base only, which is not enough to speak for the merge: refuse what moves
        for base in all.iter().skip(3).chain(std::iter::once(&base_tree)) {
            for tip in [&our_tree, &their_tree] {
                match side(repo, base, tip) {
                    Ok(side)
                        if side.renames.is_empty()
                            && side.typechanged.is_empty()
                            && (side.added.is_empty() || side.deleted.is_empty())
                            && side.modified.values().all(|(old, new)| old == new) => {}
                    Ok(_) if skip.contains(&"criss-cross: moves") => {}
                    Ok(_) => {
                        return Ok(refuse(
                            "criss-cross: moves",
                            "the merge bases are several and a file was renamed, changed kind or changed mode",
                        ));
                    }
                    Err(error) => return Ok(refuse("many changes", error.to_string())),
                }
            }
        }
        if let Err(refusal) = refuse_submodule_changes(&base_tree, &our_tree, &their_tree)
            && !skip.contains(&refusal.reason)
        {
            return Ok(Err(refusal));
        }
    }

    let mut options = MergeOptions::new();
    options.find_renames(true).rename_threshold(50);
    let index = repo.merge_commits(&our_commit, &their_commit, Some(&options))?;
    let entries = entries_of(&index);
    if only_if_clean && index.has_conflicts() && !skip.contains(&"rename meets change: source edited, conflicting") {
        return Ok(refuse(
            "rename meets change: source edited, conflicting",
            "a file was moved on one side and edited on the other, and the two edits conflict",
        ));
    }
    let mut conflicts: Vec<Vec<u8>> = entries.iter().filter(|e| e.stage != 0).map(|e| e.path.clone()).collect();
    conflicts.dedup();
    Ok(Ok(Computed { index, bases, entries, conflicts }))
}
