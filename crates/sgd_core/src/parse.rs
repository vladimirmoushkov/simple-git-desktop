//! Parsers for Git's output (ports of the parsing in `GitRepository.cs` and `GitRepository.Diff.cs`). No process and
//! no libgit2 here.

use crate::model::*;
use crate::native_write::stand::Stand;
use crate::ref_store::{Pseudo, pseudo_is_set};
use anyhow::Result;
use std::io::ErrorKind;
use std::path::Path;

/// Appended to a field or line longer than the caller's limit (C#: `GitProcess.ShortenedLineMarker`).
pub(crate) const SHORTENED_LINE_MARKER: &str = "  [line shortened]";

/// Cuts `text` to `limit` characters and marks it (C#: `SplitOutputAsync`'s `FinishSegment`).
pub(crate) fn limit_field(text: &str, limit: usize) -> String {
    // (no more characters than bytes: nothing to count in a line that short, as nearly every line of a patch is)
    if text.len() <= limit {
        return text.to_string();
    }
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}{}", &text[..end], SHORTENED_LINE_MARKER),
        None => text.to_string(),
    }
}

/// What `RepositoryStatus::operation` says while a merge is in progress.
pub const MERGE_IN_PROGRESS: &str = "Merge in progress";

/// C#: `Operation`: a merge, rebase, cherry-pick or revert in progress. What cannot be read is an error, never "none":
/// the caller would go on over an operation it did not see.
pub(crate) fn operation(git_directory: &Path) -> Result<Option<String>> {
    if git_directory.join("rebase-merge").is_dir() || git_directory.join("rebase-apply").is_dir() {
        return Ok(Some("Rebase or patch application in progress".into()));
    }
    if git_directory.join("MERGE_HEAD").is_file() {
        return Ok(Some(MERGE_IN_PROGRESS.into()));
    }
    let unread = |what: &str, error: std::io::Error| {
        crate::errors::git_error(
            format!("fatal: {what} cannot be read ({error}), so whether an operation is in progress is not known"),
            128,
        )
    };
    for (which, doing) in
        [(Pseudo::CherryPickHead, "Cherry-pick in progress"), (Pseudo::RevertHead, "Revert in progress")]
    {
        if pseudo_is_set(git_directory, which).map_err(|error| unread(which.name(), error))? {
            return Ok(Some(doing.into()));
        }
    }
    // A sequence that stopped without CHERRY_PICK_HEAD is still in progress (C#: `SequencerCommand`).
    // (bytes: the subjects in it are the commits' own, in whatever encoding)
    let todo = match std::fs::read(git_directory.join("sequencer").join("todo")) {
        Ok(todo) => todo,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(None),
        Err(error) => return Err(unread("sequencer/todo", error)),
    };
    for line in todo.split(|byte| *byte == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let command = line.split(|byte| *byte == b' ').next().unwrap_or(b"");
        return Ok(Some(if matches!(command, b"revert" | b"r") {
            "Revert in progress".into()
        } else {
            "Cherry-pick in progress".into()
        }));
    }
    Ok(None)
}

/// `operation`, and what a merge in progress brings in (`RepositoryStatus::merge_heads`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InProgress {
    pub operation: Option<String>,
    pub merge_heads: Vec<String>,
}

pub(crate) fn in_progress(git_directory: &Path) -> Result<InProgress> {
    let operation = operation(git_directory)?;
    // (no further read when no merge is in progress)
    let merge_heads = if operation.as_deref() == Some(MERGE_IN_PROGRESS) {
        let bytes = std::fs::read(git_directory.join("MERGE_HEAD")).unwrap_or_default();
        String::from_utf8_lossy(&bytes).lines().map(|line| line.trim().to_string()).collect()
    } else {
        Vec::new()
    };
    Ok(InProgress { operation, merge_heads })
}

/// What a commit says when the state is not the one the person looked at.
pub(crate) fn look_again(what: &str) -> anyhow::Error {
    crate::errors::git_error(
        format!("{what} Nothing was committed. Refresh, look at the changes, and commit again."),
        1,
    )
}

/// Refuses a commit when another operation is in progress than the one `seen` has.
pub(crate) fn refuse_other_operation(git_directory: &Path, seen: &RepositoryStatus) -> Result<()> {
    let now = in_progress(git_directory)?;
    if now.operation == seen.operation && now.merge_heads == seen.merge_heads {
        // the same merge begun again after an abort, on another commit or branch
        let moved = !now.merge_heads.is_empty() && {
            let stand = Stand::head_of(git_directory);
            (&stand.head, &stand.branch) != (&seen.head, &seen.branch)
        };
        return match moved {
            true => Err(look_again("The merge in progress is not where it was when the changes were shown.")),
            false => Ok(()),
        };
    }
    let merging = |operation: &Option<String>| operation.as_deref() == Some(MERGE_IN_PROGRESS);
    Err(look_again(&match (merging(&seen.operation), merging(&now.operation), &now.operation, &seen.operation) {
        (true, true, ..) => "The merge in progress is not the one that was shown.".to_string(),
        (true, false, ..) => "The merge in progress has ended since the changes were shown.".to_string(),
        (false, true, ..) => "A merge has begun since the changes were shown.".to_string(),
        (_, _, Some(now), _) => format!("The changes were shown before this began: {now}."),
        (_, _, None, Some(seen)) => format!("This has ended since the changes were shown: {seen}."),
        (_, _, None, None) => unreachable!("both have no operation, and no heads"),
    }))
}

/// C#: `ParsePatchAsync` over the lines of a patch.
pub(crate) fn parse_patch(lines: impl Iterator<Item = PatchText>) -> Vec<PatchLine> {
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let (mut old_remaining, mut new_remaining) = (0u32, 0u32);
    let mut result = Vec::with_capacity(lines.size_hint().0);
    for line in lines {
        if let Some((old_start, old_count, new_start, new_count)) = hunk_header(&line) {
            old_line = old_start;
            old_remaining = old_count.unwrap_or(1);
            new_line = new_start;
            new_remaining = new_count.unwrap_or(1);
            result.push(PatchLine { text: line, kind: PatchLineKind::Hunk, old_line: None, new_line: None });
        } else if !line.is_empty() && (old_remaining > 0 || new_remaining > 0) {
            match line.as_bytes()[0] {
                b'+' => {
                    new_remaining = new_remaining.saturating_sub(1);
                    result.push(PatchLine {
                        text: line,
                        kind: PatchLineKind::Added,
                        old_line: None,
                        new_line: Some(new_line),
                    });
                    new_line += 1;
                }
                b'-' => {
                    old_remaining = old_remaining.saturating_sub(1);
                    result.push(PatchLine {
                        text: line,
                        kind: PatchLineKind::Removed,
                        old_line: Some(old_line),
                        new_line: None,
                    });
                    old_line += 1;
                }
                b' ' => {
                    old_remaining = old_remaining.saturating_sub(1);
                    new_remaining = new_remaining.saturating_sub(1);
                    result.push(PatchLine {
                        text: line,
                        kind: PatchLineKind::Context,
                        old_line: Some(old_line),
                        new_line: Some(new_line),
                    });
                    old_line += 1;
                    new_line += 1;
                }
                _ => result.push(PatchLine { text: line, kind: PatchLineKind::Plain, old_line: None, new_line: None }),
            }
        } else {
            let kind = if line.starts_with('\\') { PatchLineKind::Plain } else { PatchLineKind::Header };
            result.push(PatchLine { text: line, kind, old_line: None, new_line: None });
        }
    }
    result
}

/// `^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@`
pub(crate) fn hunk_header(line: &str) -> Option<(u32, Option<u32>, u32, Option<u32>)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old_start, rest) = number(rest)?;
    let (old_count, rest) = match rest.strip_prefix(',') {
        Some(after) => {
            let (count, rest) = number(after)?;
            (Some(count), rest)
        }
        None => (None, rest),
    };
    let rest = rest.strip_prefix(" +")?;
    let (new_start, rest) = number(rest)?;
    let (new_count, rest) = match rest.strip_prefix(',') {
        Some(after) => {
            let (count, rest) = number(after)?;
            (Some(count), rest)
        }
        None => (None, rest),
    };
    rest.starts_with(" @@").then_some((old_start, old_count, new_start, new_count))
}

fn number(text: &str) -> Option<(u32, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    // C#: ParseNumber gives 0 for an overflow.
    Some((text[..end].parse().unwrap_or(0), &text[end..]))
}

/// Splits patch output as `GitProcess.StreamAsync` does with `'\n'`: lines longer than `limit` characters are cut
/// and marked; a trailing `\r` is kept (`PatchReadOptions.Complete`); no empty last segment.
pub(crate) fn split_patch_lines(output: String, limit: usize) -> PatchLines {
    let left = if output.is_empty() {
        0
    } else {
        memchr::memchr_iter(b'\n', output.as_bytes()).count() + usize::from(!output.ends_with('\n'))
    };
    PatchLines { all: std::sync::Arc::new(output), at: 0, left, limit }
}

/// The lines of a patch's text, each a part of it; a line longer than the limit is a shortened text of its own.
pub(crate) struct PatchLines {
    all: std::sync::Arc<String>,
    at: usize,
    left: usize,
    limit: usize,
}

impl Iterator for PatchLines {
    type Item = PatchText;

    fn next(&mut self) -> Option<PatchText> {
        self.left = self.left.checked_sub(1)?;
        let start = self.at;
        let end = memchr::memchr(b'\n', &self.all.as_bytes()[start..]).map_or(self.all.len(), |found| start + found);
        self.at = end + 1;
        let line = &self.all[start..end];
        // (no more characters than bytes: nothing to count in a line that short, as nearly every line of a patch is)
        if line.len() > self.limit && line.chars().nth(self.limit).is_some() {
            return Some(limit_field(line, self.limit).into());
        }
        Some(PatchText::part(&self.all, start..end))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

/// C#: a full 40 or 64 hex digit object ID (`EnsureObjectId`).
pub(crate) fn is_object_id(value: &str) -> bool {
    // id-lint: a whole id of either format
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn ensure_object_id(value: &str) -> Result<()> {
    if is_object_id(value) { Ok(()) } else { Err(anyhow::anyhow!("A full Git object ID is required.")) }
}

#[cfg(test)]
mod limit_tests {
    #[test]
    fn a_line_is_shortened_by_its_characters_not_its_bytes() {
        use super::{SHORTENED_LINE_MARKER, limit_field};
        assert_eq!(limit_field("abc", 3), "abc");
        // (more bytes than the limit, not more characters)
        assert_eq!(limit_field("ééé", 3), "ééé");
        assert_eq!(limit_field("éééé", 3), format!("ééé{SHORTENED_LINE_MARKER}"));
    }

    /// As splitting at every `\n` does, without the empty part after the last one; a long line is shortened.
    #[test]
    fn a_patch_is_split_at_every_line_feed() {
        use super::{SHORTENED_LINE_MARKER, split_patch_lines};
        let split = |text: &str| -> Vec<String> {
            split_patch_lines(text.to_string(), 3).map(|line| line.to_string()).collect()
        };
        assert_eq!(split(""), Vec::<String>::new());
        assert_eq!(split("\n"), [""]);
        assert_eq!(split("a\n\nb"), ["a", "", "b"]);
        assert_eq!(split("a\r\n b\n"), ["a\r", " b"]);
        assert_eq!(split("éééé\nab\n"), [format!("ééé{SHORTENED_LINE_MARKER}"), "ab".to_string()]);
        assert_eq!(split_patch_lines("a\nb\n".to_string(), 3).size_hint(), (2, Some(2)));
    }
}
