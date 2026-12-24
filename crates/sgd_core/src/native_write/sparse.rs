//! What a sparse checkout asks of a write: which paths belong to it, and which entries' files are there after all.
//!
//! - [`Rules`] are the patterns of `$GIT_DIR/info/sparse-checkout` (each worktree has its own), read as
//!   Git reads them: as folders ([`Cone`]) when `core.sparseCheckoutCone` is on and every line has the form
//!   `git sparse-checkout set` writes, as `.gitignore` lines otherwise.
//! - [`clear_present`] is `clear_skip_worktree_from_present_files` (`sparse-index.c`): Git takes the skip-worktree bit off
//!   every entry whose file is there when it reads the index, so that no write passes over a file somebody put there. A
//!   file behind a link counts as not there, where Git follows the link and then takes the file for deleted.
//!
//! An entry with the bit, or one outside the patterns, is never a deletion because its file is missing. What cannot be
//! read the way Git reads it is refused by name before anything is written.

use super::cone::Cone;
use crate::object_id::Format;
use crate::process::unsupported_error;
use anyhow::Result;
use git2::Repository;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;

/// A pattern file larger than this is not read.
const FILE_LIMIT: usize = 16 * 1024 * 1024;

/// The paths a sparse checkout holds.
pub(crate) enum Rules {
    /// `core.sparseCheckout` is off.
    Off,
    /// It is on and there is no pattern file: Git then takes every path as part of the checkout.
    NoFile,
    Cone(Cone),
    Lines(crate::ignore_lines::PatternLines),
}

fn refused(operation: &str, reason: impl std::fmt::Display) -> anyhow::Error {
    unsupported_error(operation.to_string(), format!("{reason}; nothing was changed"))
}

/// A yes-or-no setting; one that Git cannot read either is refused.
fn setting(repo: &Repository, operation: &str, key: &str) -> Result<bool> {
    let config = repo.config().map_err(|error| refused(operation, error.message()))?;
    let on = crate::config_value::flag(&config, key).map_err(|why| refused(operation, why))?;
    Ok(on.unwrap_or(false))
}

impl Rules {
    pub(crate) fn read(repo: &Repository, operation: &str) -> Result<Rules> {
        if !setting(repo, operation, "core.sparsecheckout")? {
            return Ok(Rules::Off);
        }
        const FILE: &str = "info/sparse-checkout";
        let bytes = match std::fs::read(repo.path().join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(Rules::NoFile);
            }
            Err(error) => return Err(refused(operation, format!("{FILE} cannot be read ({error})"))),
        };
        if bytes.len() > FILE_LIMIT {
            return Err(refused(operation, format!("{FILE} is larger than {} MiB", FILE_LIMIT / 1024 / 1024)));
        }
        if bytes.contains(&0) {
            return Err(refused(operation, format!("{FILE} has a NUL byte")));
        }
        let fold = setting(repo, operation, "core.ignorecase")?;
        Rules::parse(&bytes, setting(repo, operation, "core.sparsecheckoutcone")?, fold)
            .map_err(|reason| refused(operation, format!("{FILE} {reason}")))
    }

    fn parse(bytes: &[u8], cone: bool, fold: bool) -> std::result::Result<Rules, String> {
        if cone && let Some(cone) = Cone::parse(bytes, fold)? {
            return Ok(Rules::Cone(cone));
        }
        Ok(Rules::Lines(crate::ignore_lines::PatternLines::new(bytes, fold)))
    }

    pub(crate) fn is_off(&self) -> bool {
        matches!(self, Rules::Off)
    }

    /// Whether `path` (with `/`; a `/` at the end for a folder) is part of the checkout.
    pub(crate) fn contains(&self, path: &[u8]) -> bool {
        match self {
            Rules::Off | Rules::NoFile => true,
            _ if path.is_empty() => true,
            Rules::Cone(cone) => cone.contains(path),
            Rules::Lines(lines) => lines.contains(path),
        }
    }
}

/// Whether `core.sparseCheckout` is on.
pub(super) fn is_on(repo: &Repository, operation: &str) -> Result<bool> {
    setting(repo, operation, "core.sparsecheckout")
}

/// For a write that does not know the rules yet. (`core.sparseCheckoutCone` alone says nothing: Git does not
/// look at it then.)
pub(crate) fn refuse(repo: &Repository, operation: &str) -> Result<()> {
    match is_on(repo, operation)? {
        true => Err(refused(operation, "core.sparseCheckout is on in this repository, which is not supported here")),
        false => Ok(()),
    }
}

/// The index file `bytes` without the skip-worktree bit on the entries whose file is there. None when there is nothing to
/// do: no such entry, no sparse checkout, or `sparse.expectFilesOutsideOfPatterns`.
pub(crate) fn clear_present(repo: &Repository, ids: Format, bytes: &[u8], operation: &str) -> Result<Option<Vec<u8>>> {
    let Some(workdir) = repo.workdir() else { return Ok(None) };
    if !setting(repo, operation, "core.sparsecheckout")?
        || setting(repo, operation, "sparse.expectfilesoutsideofpatterns")?
    {
        return Ok(None);
    }
    let unread = || refused(operation, "the index has a form this engine does not read");
    let mut disk = Disk { workdir, folders: HashMap::new() };
    let mut found: Vec<usize> = Vec::new();
    let end = bytes.len().checked_sub(ids.raw_len()).ok_or_else(unread)?;
    let read = for_each_flagged(bytes, end, ids.raw_len(), |path, flags_at| {
        if disk.has(path, operation)? {
            found.push(flags_at);
        }
        Ok(())
    })?;
    read.ok_or_else(unread)?;
    if found.is_empty() {
        return Ok(None);
    }
    let mut bytes = bytes.to_vec();
    for at in found {
        bytes[at] &= !SKIP_WORKTREE_BYTE;
    }
    // (`index.skipHash` writes zeros there)
    if bytes[end..].iter().any(|byte| *byte != 0) {
        let digest = ids.file_digest(&bytes[..end]);
        bytes[end..].copy_from_slice(&digest);
    }
    Ok(Some(bytes))
}

/// Whether Git would take the bit off the entry of `path`, as [`clear_present`] does. False when it cannot be told.
pub(crate) fn is_present(repo: &Repository, path: &str) -> bool {
    const OPERATION: &str = "read the file";
    let applies = setting(repo, OPERATION, "core.sparsecheckout").unwrap_or(false)
        && !setting(repo, OPERATION, "sparse.expectfilesoutsideofpatterns").unwrap_or(true);
    applies
        && repo.workdir().is_some_and(|workdir| {
            let mut disk = Disk { workdir, folders: HashMap::new() };
            disk.has(path.as_bytes(), OPERATION).unwrap_or(false)
        })
}

/// The skip-worktree bit in the first byte of an entry's extended flags.
const SKIP_WORKTREE_BYTE: u8 = 0x40;

/// Calls `found` with the path of every entry that has the skip-worktree bit, and the place of its extended flags, and
/// returns where the entries end. None when the file is not an index of version 2, 3 or 4.
fn for_each_flagged(
    data: &[u8],
    end: usize,
    raw_len: usize,
    mut found: impl FnMut(&[u8], usize) -> Result<()>,
) -> Result<Option<usize>> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(b"DIRC"), Some(version @ 2..=4), Some(count)) = (data.get(..4), word(4), word(8)) else {
        return Ok(None);
    };
    let mut at = 12;
    let mut path: Vec<u8> = Vec::new();
    for _ in 0..count {
        let start = at;
        at += 40 + raw_len;
        let Some(flags) = data[..end].get(at..at + 2) else { return Ok(None) };
        let extended = flags[0] & 0x40 != 0;
        at += 2;
        let flags_at = at;
        let mut skipped = false;
        if extended {
            let Some(more) = data[..end].get(at..at + 2).filter(|_| version > 2) else { return Ok(None) };
            skipped = more[0] & SKIP_WORKTREE_BYTE != 0;
            at += 2;
        }
        let mut keep = 0;
        if version == 4 {
            let Some(strip) = crate::index::read_offset_varint(data, &mut at) else { return Ok(None) };
            let Some(kept) = usize::try_from(strip).ok().and_then(|strip| path.len().checked_sub(strip)) else {
                return Ok(None);
            };
            keep = kept;
        }
        let Some(length) = data[..end].get(at..).and_then(|rest| rest.iter().position(|byte| *byte == 0)) else {
            return Ok(None);
        };
        path.truncate(keep);
        path.extend_from_slice(&data[at..at + length]);
        at = if version == 4 { at + length + 1 } else { start + ((at - start + length + 8) & !7) };
        if skipped {
            found(&path, flags_at)?;
        }
    }
    Ok((at <= end).then_some(at))
}

/// Whether two index files hold the same entries, stat data and flags included. (What follows them, such as the cached
/// trees, may differ.) False when one cannot be read.
pub(super) fn same_entries(ids: Format, one: &[u8], other: &[u8]) -> bool {
    let entries = |bytes: &[u8]| {
        let end = bytes.len().checked_sub(ids.raw_len())?;
        for_each_flagged(bytes, end, ids.raw_len(), |_, _| Ok(())).ok().flatten()
    };
    match (entries(one), entries(other)) {
        (Some(one_end), Some(other_end)) => one[..one_end] == other[..other_end],
        _ => false,
    }
}

/// What is there below the working folder, looked at without following a link, each folder once.
struct Disk<'a> {
    workdir: &'a Path,
    /// Whether a folder is there and is a folder.
    folders: HashMap<Vec<u8>, bool>,
}

impl Disk<'_> {
    fn has(&mut self, path: &[u8], operation: &str) -> Result<bool> {
        if let Some(slash) = path.iter().rposition(|byte| *byte == b'/')
            && !self.has_folder(&path[..slash], operation)?
        {
            return Ok(false);
        }
        Ok(self.look(path, operation)?.is_some())
    }

    fn has_folder(&mut self, folder: &[u8], operation: &str) -> Result<bool> {
        if let Some(known) = self.folders.get(folder) {
            return Ok(*known);
        }
        let above = match folder.iter().rposition(|byte| *byte == b'/') {
            Some(slash) => self.has_folder(&folder[..slash], operation)?,
            None => true,
        };
        let there = above
            && self.look(folder, operation)?.is_some_and(|(path, meta)| super::leading_link::is_folder(&path, &meta));
        self.folders.insert(folder.to_vec(), there);
        Ok(there)
    }

    fn look(&self, path: &[u8], operation: &str) -> Result<Option<(std::path::PathBuf, std::fs::Metadata)>> {
        let shown = || String::from_utf8_lossy(path).into_owned();
        let Some(name) = crate::paths::from_bytes(path) else {
            return Err(refused(operation, format!("{} is a name this system cannot have", shown())));
        };
        let full = self.workdir.join(name);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) => Ok(Some((full, meta))),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
            Err(error) => Err(refused(
                operation,
                format!("whether {} (outside the sparse checkout) is there cannot be told ({error})", shown()),
            )),
        }
    }
}

/// `advise_on_updating_sparse_paths`: what Git says about paths it left alone. `advice` is `advice.updateSparsePath`.
pub(crate) fn left_alone(paths: &[String], advice: Option<bool>) -> String {
    let mut message = format!(
        "The following paths and/or pathspecs matched paths that exist\noutside of your sparse-checkout definition, so \
         will not be\nupdated in the index:\n{}",
        paths.join("\n")
    );
    if advice != Some(false) {
        message.push_str(
            "\nhint: If you intend to update such entries, try one of the following:\nhint: * Use the --sparse \
             option.\nhint: * Disable or modify the sparsity rules.",
        );
        if advice.is_none() {
            message.push_str("\nhint: Disable this message with \"git config set advice.updateSparsePath false\"");
        }
    }
    message
}
