//! What a sparse checkout asks of a write: which paths belong to it, and which entries' files are there after all.
//!
//! - [`Rules`] are the patterns of `$GIT_DIR/info/sparse-checkout` (each worktree has its own), read as
//!   Git reads them: as folders ([`Cone`]) when `core.sparseCheckoutCone` is on and every line has the form
//!   `git sparse-checkout set` writes, as `.gitignore` lines otherwise.
//! - [`clear_present`] takes the skip-worktree bit off every entry whose file is there, as Git does when it reads the
//!   index, so that no write passes over a file somebody put there (present.rs).
//!
//! An entry with the bit, or one outside the patterns, is never a deletion because its file is missing. What cannot be
//! read the way Git reads it is refused by name before anything is written.

use super::cone::Cone;
use super::present::{self, LeftOut};
use crate::index::IndexFile;
use crate::object_id::Format;
use crate::process::unsupported_error;
use anyhow::Result;
use git2::Repository;
use std::io::ErrorKind;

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

pub(super) fn refused(operation: &str, reason: impl std::fmt::Display) -> anyhow::Error {
    unsupported_error(operation.to_string(), format!("{reason}; nothing was changed"))
}

/// A yes-or-no setting; one that Git cannot read either is refused.
fn setting(repo: &Repository, operation: &str, key: &str) -> Result<bool> {
    flag(repo, key).map_err(|why| refused(operation, why))
}

fn flag(repo: &Repository, key: &str) -> std::result::Result<bool, String> {
    let config = repo.config().map_err(|error| error.message().to_string())?;
    let on = crate::config_value::flag(&config, key).map_err(|why| why.to_string())?;
    Ok(on.unwrap_or(false))
}

impl Rules {
    pub(crate) fn read(repo: &Repository, operation: &str) -> Result<Rules> {
        Ok(Rules::read_with_file(repo, operation)?.0)
    }

    /// The rules, and the pattern file they were read from (None when the sparse checkout is off or there is no file).
    pub(crate) fn read_with_file(repo: &Repository, operation: &str) -> Result<(Rules, Option<Vec<u8>>)> {
        if !setting(repo, operation, "core.sparsecheckout")? {
            return Ok((Rules::Off, None));
        }
        const FILE: &str = "info/sparse-checkout";
        let bytes = match std::fs::read(repo.path().join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok((Rules::NoFile, None));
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
        let rules = Rules::parse(&bytes, setting(repo, operation, "core.sparsecheckoutcone")?, fold)
            .map_err(|reason| refused(operation, format!("{FILE} {reason}")))?;
        Ok((rules, Some(bytes)))
    }

    /// Whether both are of one kind: the same rules when their pattern files hold the same.
    pub(crate) fn is_alike(&self, other: &Rules) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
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

/// [`Rules::contains`] for the entries of an index, one after the other: those of a folder follow each other, and what the
/// rules say about the folder is asked once. Any other order gives the same answers.
pub(super) struct InOrder<'a> {
    rules: &'a Rules,
    /// The folder of the last path, with the `/` at its end, and the answer for its files.
    folder: Vec<u8>,
    is_held: bool,
}

impl<'a> InOrder<'a> {
    pub(super) fn new(rules: &'a Rules) -> InOrder<'a> {
        InOrder { rules, folder: Vec::new(), is_held: false }
    }

    pub(super) fn contains(&mut self, path: &[u8]) -> bool {
        let Some(slash) = path.iter().rposition(|byte| *byte == b'/') else { return self.rules.contains(path) };
        if let Rules::Lines(lines) = self.rules
            && let Some(said) = lines.names(path)
        {
            return said;
        }
        let folder = &path[..=slash];
        if self.folder != folder {
            self.is_held = match self.rules {
                Rules::Off | Rules::NoFile => true,
                Rules::Cone(cone) => cone.contains(folder),
                Rules::Lines(lines) => lines.folders_above_hold(folder),
            };
            self.folder.clear();
            self.folder.extend_from_slice(folder);
        }
        self.is_held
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
    let looks = looks_for_files(repo).map_err(|why| refused(operation, why))?;
    let (Some(top), true) = (repo.workdir(), looks) else { return Ok(None) };
    let Some(end) = bytes.len().checked_sub(ids.raw_len()) else { return Ok(None) };
    // (their paths, one after another: an allocation for each of 100,000 took longer than the looks at the folders)
    let (mut names, mut ends): (Vec<u8>, Vec<(usize, usize)>) = Default::default();
    let is_read = for_each_flagged(bytes, end, ids.raw_len(), |path, place| {
        names.extend_from_slice(path);
        ends.push((names.len(), place));
        Ok(())
    })?;
    let mut start = 0;
    let left_out: Vec<LeftOut<'_>> = ends
        .into_iter()
        .map(|(end, place)| LeftOut { path: &names[std::mem::replace(&mut start, end)..end], place })
        .collect();
    let stops = |name: &[u8], error: std::io::Error| {
        Err(refused(
            operation,
            format!("it cannot be told whether {} is there: {error}", String::from_utf8_lossy(name)),
        ))
    };
    // (what cannot be read is refused where the index is opened)
    let places = if is_read.is_some() { present::places(top, &left_out, &stops)? } else { Vec::new() };
    if places.is_empty() {
        return Ok(None);
    }
    let mut cleared = bytes.to_vec();
    for place in places {
        cleared[place] &= !SKIP_WORKTREE_BYTE;
    }
    let digest = ids.file_digest(&cleared[..end]);
    cleared[end..].copy_from_slice(&digest);
    Ok(Some(cleared))
}

/// The same answer for a read: the places in `index.entries` that would lose the bit, each stage of an unmerged path by
/// itself. It is asked of the engine's own index, since the one of an open repository has another order when
/// `core.ignoreCase` is on. A read goes on where a write stops: an entry keeps its bit when it cannot be told whether its file is
/// there, as in `git status`, and when its name is not text.
#[allow(dead_code)] // the reading of a sparse checkout calls it
pub(crate) fn present_in(repo: &Repository, index: &IndexFile, operation: &str) -> Result<Vec<usize>> {
    let looks = looks_for_files(repo).map_err(|why| unsupported_error(operation.to_string(), why))?;
    let (Some(top), true) = (repo.workdir(), looks) else { return Ok(Vec::new()) };
    let left_out: Vec<LeftOut<'_>> = index
        .entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.skip_worktree && !entry.invalid_text)
        .map(|(place, entry)| LeftOut { path: entry.path.as_bytes(), place })
        .collect();
    present::places(top, &left_out, &|_, _| Ok(()))
}

/// Whether Git looks for the files of the entries outside the checkout at all.
fn looks_for_files(repo: &Repository) -> std::result::Result<bool, String> {
    Ok(flag(repo, "core.sparsecheckout")? && !flag(repo, "sparse.expectfilesoutsideofpatterns")?)
}

/// Whether Git would take the bit off the entry of `path`, as [`clear_present`] does. False when it cannot be told.
pub(crate) fn is_present(repo: &Repository, path: &str) -> bool {
    let entry = LeftOut { path: path.as_bytes(), place: 0 };
    looks_for_files(repo).unwrap_or(false)
        && repo
            .workdir()
            .and_then(|top| present::places(top, &[entry], &|_, _| Ok(())).ok())
            .is_some_and(|places| !places.is_empty())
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
    for_each_entry(data, end, raw_len, |entry| match entry.is_left_out {
        true => found(entry.path, entry.flags_at),
        false => Ok(()),
    })
}

/// An entry in the bytes of an index file.
struct RawEntry<'d> {
    path: &'d [u8],
    /// The skip-worktree bit.
    is_left_out: bool,
    /// The place of the extended flags, where it has them.
    flags_at: usize,
}

/// Calls `found` with every entry, each stage by itself, and returns where the entries end: `end` is where the checksum
/// begins. None as for [`for_each_flagged`]. Nothing else is checked.
fn for_each_entry(
    data: &[u8],
    end: usize,
    raw_len: usize,
    mut found: impl FnMut(RawEntry<'_>) -> Result<()>,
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
        found(RawEntry { path: &path, is_left_out: skipped, flags_at })?;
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

/// What `git add` and `git rm` say about paths outside that they left alone, word for word
/// (`tests/native_staging/sparse.rs`: `paths_outside_by_name_in_every_form`). `advice` is `advice.updateSparsePath`.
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

#[cfg(test)]
mod tests {
    use super::{InOrder, Rules};

    /// Every path of up to three folders over a few names, sorted, backwards, and with the folders mixed.
    #[test]
    fn asking_in_order_gives_the_answers_of_asking_one_by_one() {
        let names = ["a", "b", "B", "c.txt"];
        let mut paths: Vec<String> = names.map(String::from).to_vec();
        for _ in 0..3 {
            let longer: Vec<String> =
                paths.iter().flat_map(|path| names.map(|name| format!("{path}/{name}"))).collect();
            paths.extend(longer);
        }
        paths.sort();
        paths.dedup();
        let backwards: Vec<String> = paths.iter().rev().cloned().collect();
        let mixed: Vec<String> = (0..paths.len()).map(|at| paths[at * 7 % paths.len()].clone()).collect();
        let files: [(&str, bool); 9] = [
            ("/*\n!/*/\n/a/\n", true),
            ("/*\n!/*/\n/a/\n!/a/*/\n/a/b/\n", true),
            ("/*\n", true),
            ("/a/\n!c.txt\n", false),
            ("a\n!/a/b/\n/a/b/c.txt\n", false),
            ("*.txt\n!/b/a/c.txt\n", false),
            ("/*\n!b\n", false),
            ("!/a/\n/a/b/a\n", false),
            ("", false),
        ];
        for (file, cone) in files {
            for fold in [false, true] {
                let rules = Rules::parse(file.as_bytes(), cone, fold).unwrap();
                assert_eq!(matches!(rules, Rules::Cone(_)), cone, "{file:?}");
                let mut held = 0;
                for order in [&paths, &backwards, &mixed] {
                    let mut in_order = InOrder::new(&rules);
                    for path in order {
                        let one = rules.contains(path.as_bytes());
                        assert_eq!(in_order.contains(path.as_bytes()), one, "{file:?}, {fold}, {path}");
                        held += usize::from(one);
                    }
                }
                assert_eq!(held == 0, file.is_empty(), "{file:?}, {fold}: {held}");
            }
        }
    }
}
