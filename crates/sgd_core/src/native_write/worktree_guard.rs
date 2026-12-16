//! Before a move changes any file of the working folder: a proof, for every path it will write or remove, that nothing
//! can be lost. What cannot be proven is refused, by name, and nothing has been changed then.
//!
//! This replaces a list of cases that libgit2 gets wrong (each one found after the last review) by one rule that holds
//! for everything the move touches. It reads only; the index is the locked copy of the caller's transaction. Discard,
//! restore, merge, cherry-pick and fast-forward use it the same way: describe the paths as [`Change`]s and call
//! [`prove`] under the index lock, directly before the checkout.
//!
//! The rules, for each [`Change`] (a path the move writes or removes):
//!
//! 1. **Look at the disk itself**, whatever `core.ignorecase` says. Every part of the path must exist with exactly the
//!    spelling a directory listing gives, or not exist at all. Another spelling (`docs` for `Docs`, `c.txt` for `C.TXT`,
//!    a composed `é` for a decomposed one) is refused.
//! 2. A path that is **removed or replaced** must hold, on the disk, nothing, or a file of the same kind whose content
//!    is the index's (libgit2's status: stat as Git does, else the hash through the filters).
//! 3. A path that is **added** must have nothing on the disk, or be one the index already has with the target's entry
//!    (Git then leaves the working file alone: those paths are returned as [`Proof::skip`], the caller does not
//!    check them out). Anything else, an untracked file with the target's own content included, is refused as Git does;
//!    an *ignored* file is refused by name (Git would overwrite it).
//! 4. A **folder that becomes a file**, a link or a submodule: everything below it must be a file the move removes
//!    (rule 2). Anything else in it, ignored files and embedded repositories included, is refused and listed.
//! 5. A parent that is a **link, a junction or another reparse point** is refused: nothing is written or deleted
//!    through it.
//! 6. Paths stay **bytes**: a path that is not UTF-8, or that Windows cannot hold (reserved names, a trailing dot or
//!    space, `:` and the like), and a `.git` component, are refused, never skipped.
//!
//! A folder that only goes away (its tracked files are removed and nothing takes its place) may keep untracked or
//! ignored content: the checkout removes tracked files and empty folders only, and Git leaves the folder as well.

use super::checkout_guards::Change;
use crate::Git;
use crate::model::RepositoryLocation;
use crate::native_ignore::IgnoreAnswer;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Index, Oid, Repository, Status};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const GITLINK: u32 = 0o160000;
const SPELLING: &str = "a name on the disk is spelled differently from the name in the repository";
const LINKED: &str = "a folder in the path is a link, a junction or another reparse point";
const BYTES: &str = "a path that this system cannot hold exactly or that is not text";
const IGNORED: &str = "an ignored file would be overwritten (Git overwrites it, this engine does not yet)";
const SWAP: &str = "the move turns a folder into a file (or the reverse) at a name that an ignore rule matches, and libgit2 and Git decide differently there";
const GONE_SWAP: &str = "a tracked file that is missing from the disk is replaced by a folder or by another kind of file, which libgit2 cannot do";
const STAGED_SWAP: &str =
    "a staged change lies where a folder becomes a file (or a file a folder), which libgit2 does not handle like Git";
const SHAPE: &str = "what is on the disk is not the kind of thing the repository has at that path";

/// What the proof found out: the paths the caller must leave out of the checkout.
#[derive(Debug, Default)]
pub struct Proof {
    /// Paths whose index entry already is the target's: Git leaves the working file as it is, so the checkout must too.
    pub skip: HashSet<String>,
}

#[derive(Default)]
struct Found {
    spelling: Vec<String>,
    linked: Vec<String>,
    bytes: Vec<String>,
    ignored: Vec<String>,
    /// Untracked or ignored: told apart at the end, by the ignore reader, for the wording only (both refuse).
    unknown: Vec<String>,
    shape: Vec<String>,
    swap: Vec<String>,
    gone_swap: Vec<String>,
    staged_swap: Vec<String>,
    /// Tracked, changed on the disk: Git's "local changes ... would be overwritten".
    modified: Vec<String>,
    /// Untracked, in the way: Git's "untracked working tree files would be overwritten".
    untracked: Vec<String>,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.spelling.is_empty()
            && self.linked.is_empty()
            && self.bytes.is_empty()
            && self.ignored.is_empty()
            && self.unknown.is_empty()
            && self.shape.is_empty()
            && self.swap.is_empty()
            && self.gone_swap.is_empty()
            && self.staged_swap.is_empty()
            && self.modified.is_empty()
            && self.untracked.is_empty()
    }
}

/// Git's wording for untracked files in the way (exit 1).
pub fn untracked_overwritten(paths: &[String], verb: &str) -> anyhow::Error {
    let mut list = String::new();
    for path in paths {
        list.push_str(&format!("\t{path}\n"));
    }
    git_error(
        format!(
            "error: The following untracked working tree files would be overwritten by {verb}:\n{list}\
             Please move or remove them before you switch branches.\nAborting"
        ),
        1,
    )
}

struct Disk<'a> {
    workdir: &'a Path,
    listings: HashMap<PathBuf, Option<HashSet<OsString>>>,
}

enum Look {
    /// Nothing there (or nothing below a part that is missing).
    Missing,
    /// There, with exactly this spelling and kind.
    Exact { dir: bool },
    /// Something answers to the name, but no entry of the listing has this spelling.
    OtherSpelling,
    /// A part above is a link or reparse point.
    Linked,
    /// A part above is a file where a folder would be needed; its path.
    FileAbove(String),
}

impl<'a> Disk<'a> {
    fn listing(&mut self, folder: &Path) -> Option<&HashSet<OsString>> {
        self.listings
            .entry(folder.to_path_buf())
            .or_insert_with(|| {
                let entries = std::fs::read_dir(folder).ok()?;
                Some(entries.flatten().map(|entry| entry.file_name()).collect())
            })
            .as_ref()
    }

    fn look(&mut self, relative: &str) -> Look {
        let parts: Vec<&str> = relative.split('/').collect();
        let mut current = self.workdir.to_path_buf();
        for (at, part) in parts.iter().enumerate() {
            let last = at + 1 == parts.len();
            let exact = match self.listing(&current) {
                Some(listing) => listing.contains(&OsString::from(part)),
                None => return Look::Missing,
            };
            let next = current.join(part);
            let meta = std::fs::symlink_metadata(&next);
            if !exact {
                return if meta.is_ok() { Look::OtherSpelling } else { Look::Missing };
            }
            let Ok(meta) = meta else { return Look::Missing };
            if last {
                return Look::Exact { dir: meta.is_dir() };
            }
            if meta.file_type().is_symlink() || crate::native::is_reparse_point(&next) {
                return Look::Linked;
            }
            if !meta.is_dir() {
                return Look::FileAbove(parts[..=at].join("/"));
            }
            current = next;
        }
        Look::Missing
    }
}

/// Why Windows (or Git) cannot hold `component` as it is, if it cannot.
fn unholdable(component: &str) -> Option<&'static str> {
    let folded = component.to_ascii_lowercase();
    if folded == ".git" || folded == ".git." || folded == ".git " || folded == "git~1" {
        return Some("a .git folder");
    }
    if !cfg!(windows) {
        return None;
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return Some("a trailing dot or space");
    }
    if component.chars().any(|c| (c as u32) < 32 || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')) {
        return Some("a character Windows does not allow in names");
    }
    let stem = folded.split('.').next().unwrap_or("");
    let reserved = matches!(stem, "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit());
    reserved.then_some("a reserved device name")
}

/// Tracked and different on the disk from what the index has (a missing file is nothing to lose).
fn modified_in_worktree(repo: &Repository, path: &str) -> Option<bool> {
    let status = repo.status_file(Path::new(path)).ok()?;
    Some(status.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE | Status::WT_RENAMED))
}

/// The working file's bytes are the blob's, as they are or with their line ends made LF (autocrlf).
fn content_is(repo: &Repository, path: &str, id: Oid) -> bool {
    let Some(full) = repo.workdir().map(|w| w.join(path)) else { return false };
    let Ok(bytes) = std::fs::read(full) else { return false };
    let hash = |data: &[u8]| Oid::hash_object(git2::ObjectType::Blob, data).ok();
    if hash(&bytes) == Some(id) {
        return true;
    }
    let mut lf = Vec::with_capacity(bytes.len());
    for (at, byte) in bytes.iter().enumerate() {
        if !(*byte == b'\r' && bytes.get(at + 1) == Some(&b'\n')) {
            lf.push(*byte);
        }
    }
    hash(&lf) == Some(id)
}

/// After a write: the file is there and is what the index has.
fn matches_index(repo: &Repository, path: &str) -> bool {
    repo.status_file(Path::new(path))
        .map(|status| {
            !status.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE | Status::WT_RENAMED | Status::WT_DELETED)
        })
        .unwrap_or(false)
}

/// Everything below `folder` (relative `relative`) that is not a file `covered` names: untracked and ignored files, and
/// embedded repositories (listed as the folder, not file by file).
fn uncovered_below(folder: &Path, relative: &str, covered: &HashSet<&str>, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if out.len() >= 50 {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{relative}/{name}");
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            if entry.path().join(".git").exists() {
                out.push(path);
            } else {
                uncovered_below(&entry.path(), &path, covered, out);
            }
        } else if !covered.contains(path.as_str()) {
            out.push(path);
        }
    }
}

/// Proves the move of `changes` safe under the locked `index` of `repo`, or refuses. `verb` is "checkout" for Git's
/// wording of untracked files in the way.
pub fn prove(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    index: &Index,
    changes: &[Change],
    operation: &str,
) -> Result<Proof> {
    let workdir = repo.workdir().ok_or_else(|| {
        unsupported_error(
            operation.to_string(),
            "the repository has no working folder; nothing was changed".to_string(),
        )
    })?;
    let mut disk = Disk { workdir, listings: HashMap::new() };
    let mut found = Found::default();
    let mut proof = Proof::default();
    let removed: HashSet<&str> = changes
        .iter()
        .filter(|c| matches!(c.old, Some((_, mode)) if mode != GITLINK))
        .map(|c| c.path.as_str())
        .collect();
    // the folders the move removes files from and adds files to: a name in both roles changes between file and folder
    let folders = |wanted: bool| -> HashSet<&str> {
        let mut set = HashSet::new();
        for change in changes.iter().filter(|c| if wanted { c.old.is_some() } else { c.new.is_some() }) {
            let mut end = change.path.len();
            while let Some(at) = change.path[..end].rfind('/') {
                set.insert(&change.path[..at]);
                end = at;
            }
        }
        set
    };
    let added_files: HashSet<&str> =
        changes.iter().filter(|c| c.old.is_none() && c.new.is_some()).map(|c| c.path.as_str()).collect();
    let folders_leaving = folders(true);
    let folders_arriving = folders(false);

    for change in changes {
        let path = change.path.as_str();
        // rule 6
        if let Some(problem) = path.split('/').find_map(unholdable) {
            found.bytes.push(format!("{path} ({problem})"));
            continue;
        }
        // rule 3, first half: the index already has the target's entry
        let staged = index.get_path(Path::new(path), 0).map(|entry| (entry.id, entry.mode));
        if change.new.is_some() && staged == change.new {
            proof.skip.insert(path.to_string());
            continue;
        }
        // a removal inside a folder that becomes a file, or of a file that becomes a folder, whose index entry is not
        // what the branch being left has (a staged deletion): libgit2 leaves the new entry out
        if change.old.is_some() && change.new.is_none() && staged != change.old {
            let mut end = path.len();
            let mut below_a_file = false;
            while let Some(at) = path[..end].rfind('/') {
                below_a_file |= added_files.contains(&path[..at]);
                end = at;
            }
            if below_a_file || folders_arriving.contains(path) {
                found.staged_swap.push(path.to_string());
                continue;
            }
        }
        // a folder that becomes a file, or a file that becomes a folder, at a name an ignore rule matches
        let turns = (change.old.is_none() && change.new.is_some() && folders_leaving.contains(path))
            || (change.new.is_none() && change.old.is_some() && folders_arriving.contains(path));
        // Here libgit2's own answer is the one that counts (its checkout decides by the same rules), negated rules
        // that it gets wrong included; an error counts as ignored, which refuses.
        let libgit2_ignores = |name: &str| repo.is_path_ignored(name).unwrap_or(true);
        if turns && (libgit2_ignores(path) || libgit2_ignores(&format!("{path}/"))) {
            found.swap.push(path.to_string());
            continue;
        }
        // rules 1 and 5, and what is on the disk
        let state = disk.look(path);
        let exact_dir = match state {
            Look::Missing => None,
            Look::Exact { dir } => Some(dir),
            Look::OtherSpelling => {
                found.spelling.push(path.to_string());
                continue;
            }
            Look::Linked => {
                found.linked.push(path.to_string());
                continue;
            }
            Look::FileAbove(file) => {
                // a file where a folder is needed: fine when the move removes that file (rule 2 judges it), and a
                // removal has nothing to write there
                if change.new.is_some() && !removed.contains(file.as_str()) {
                    found.unknown.push(file);
                }
                continue;
            }
        };
        let Some(is_dir) = exact_dir else {
            if change.old.is_some() && change.new.is_none() && folders_arriving.contains(path) {
                found.gone_swap.push(path.to_string());
            }
            // a file that is missing from the disk and changes kind (file, link): libgit2 writes the wrong entry
            if let (Some((_, was)), Some((_, will))) = (change.old, change.new)
                && was & 0o170000 != will & 0o170000
            {
                found.gone_swap.push(path.to_string());
            }
            continue;
        };

        // rule 2: removed or replaced
        if let Some((_, old_mode)) = change.old {
            // the index must hold what the branch being left has: a staged deletion or change is somebody's work
            if staged != change.old {
                found.modified.push(path.to_string());
                continue;
            }
            if old_mode == GITLINK {
                // a submodule's folder: only an empty one, or one the target's entry takes over, goes (see the caller's
                // own check of removed submodules); nothing else to judge here
                if change.new.is_some_and(|(_, mode)| mode != GITLINK) && is_dir {
                    let mut inside = Vec::new();
                    uncovered_below(&workdir.join(path), path, &removed, &mut inside);
                    found.untracked.extend(inside);
                }
                continue;
            }
            if is_dir {
                found.shape.push(format!("{path} (a folder is there)"));
                continue;
            }
            match modified_in_worktree(repo, path) {
                Some(false) => {}
                // changed, but already what the branch brings (an earlier attempt wrote it): nothing is lost
                Some(true)
                    if change
                        .new
                        .is_some_and(|(id, mode)| mode & 0o170000 == 0o100000 && content_is(repo, path, id)) => {}
                Some(true) => found.modified.push(path.to_string()),
                None => found.shape.push(format!("{path} (its state could not be read)")),
            }
            continue;
        }

        // rules 3 and 4: added
        let Some((new_id, new_mode)) = change.new else { continue };
        if is_dir {
            if new_mode == GITLINK {
                // a folder where a submodule goes: empty, or the repository the entry names
                let inside = workdir.join(path);
                let empty = std::fs::read_dir(&inside).map(|mut e| e.next().is_none()).unwrap_or(false);
                if !empty && !names_commit(&inside, new_id) {
                    let mut listed = Vec::new();
                    uncovered_below(&inside, path, &removed, &mut listed);
                    found.untracked.extend(if listed.is_empty() { vec![path.to_string()] } else { listed });
                }
            } else {
                let mut listed = Vec::new();
                uncovered_below(&workdir.join(path), path, &removed, &mut listed);
                found.unknown.extend(listed);
            }
        } else if staged.is_none() {
            found.unknown.push(path.to_string());
        } else {
            // tracked in the index with something else than the target's entry: the staged-change guard's business
            found.modified.push(path.to_string());
        }
    }
    if found.is_empty() {
        return Ok(proof);
    }
    // Ignored against untracked is the ignore reader's answer (Git's own rules), used for the wording only: both
    // refuse. A path it cannot judge counts as ignored, the refusal that says this engine does not do it.
    if !found.unknown.is_empty() {
        let unknown = std::mem::take(&mut found.unknown);
        let asked: Vec<&str> = unknown.iter().map(String::as_str).collect();
        let answers = git.paths_ignored(location, &asked);
        for (path, answer) in unknown.into_iter().zip(answers) {
            match answer {
                IgnoreAnswer::NotIgnored => found.untracked.push(path),
                IgnoreAnswer::Ignored | IgnoreAnswer::CannotTell(_) => found.ignored.push(path),
            }
        }
    }
    Err(refusal(operation, found))
}

/// Whether `folder` is a repository whose HEAD is `id` (an embedded repository that is the submodule the target names).
fn names_commit(folder: &Path, id: Oid) -> bool {
    git2::Repository::open(folder).ok().and_then(|repo| repo.head().ok()?.target()).is_some_and(|head| head == id)
}

fn refusal(operation: &str, found: Found) -> anyhow::Error {
    let mut reasons: Vec<String> = Vec::new();
    let list = |what: &str, paths: &[String]| {
        let shown: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
        format!("{what}: {}{}", shown.join(", "), if paths.len() > 5 { ", ..." } else { "" })
    };
    if !found.spelling.is_empty() {
        reasons.push(list(SPELLING, &found.spelling));
    }
    if !found.linked.is_empty() {
        reasons.push(list(LINKED, &found.linked));
    }
    if !found.bytes.is_empty() {
        reasons.push(list(BYTES, &found.bytes));
    }
    if !found.ignored.is_empty() {
        reasons.push(list(IGNORED, &found.ignored));
    }
    if !found.shape.is_empty() {
        reasons.push(list(SHAPE, &found.shape));
    }
    if !found.swap.is_empty() {
        reasons.push(list(SWAP, &found.swap));
    }
    if !found.staged_swap.is_empty() {
        reasons.push(list(STAGED_SWAP, &found.staged_swap));
    }
    if !found.gone_swap.is_empty() {
        reasons.push(list(GONE_SWAP, &found.gone_swap));
    }
    if !reasons.is_empty() {
        return unsupported_error(operation.to_string(), format!("{}; nothing was changed", reasons.join("; ")));
    }
    if !found.modified.is_empty() {
        return super::checkout_guards::would_be_overwritten(&found.modified);
    }
    untracked_overwritten(&found.untracked, "checkout")
}

/// After the checkout and before the index is saved: every path that was written is what the target says. A difference
/// is returned for the caller to report as a partial write.
pub fn verify_written(repo: &Repository, index: &Index, changes: &[Change], skip: &HashSet<String>) -> Vec<String> {
    let mut wrong = Vec::new();
    for change in changes {
        if skip.contains(&change.path) {
            continue;
        }
        let entry = index.get_path(Path::new(&change.path), 0);
        match change.new {
            None => {
                if entry.is_some() {
                    wrong.push(format!("{} should have left the index", change.path));
                }
            }
            Some((id, mode)) => {
                let Some(entry) = entry else {
                    wrong.push(format!("{} is not in the index", change.path));
                    continue;
                };
                if entry.id != id || entry.mode != mode {
                    wrong.push(format!("{} has the wrong index entry", change.path));
                    continue;
                }
                if mode == GITLINK {
                    if !repo.workdir().is_some_and(|w| w.join(&change.path).is_dir()) {
                        wrong.push(format!("{} (the submodule's folder) is missing", change.path));
                    }
                    continue;
                }
                if mode == 0o120000 {
                    // a link: a real one points where the blob says, a plain file (core.symlinks=false) holds it
                    let blob = repo.find_blob(id).map(|b| b.content().to_vec()).unwrap_or_default();
                    let path = repo.workdir().map(|w| w.join(&change.path));
                    let same = path.is_some_and(|path| match std::fs::read_link(&path) {
                        Ok(target) => target.to_string_lossy().as_bytes() == blob.as_slice(),
                        Err(_) => std::fs::read(&path).is_ok_and(|content| content == blob),
                    });
                    if !same {
                        wrong.push(format!("{} on the disk is not what the target says", change.path));
                    }
                    continue;
                }
                if !content_is(repo, &change.path, id) && !matches_index(repo, &change.path) {
                    wrong.push(format!("{} on the disk is not what the target says", change.path));
                }
            }
        }
    }
    wrong
}
