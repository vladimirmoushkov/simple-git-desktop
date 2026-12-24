//! Parsers for Git's output (ports of the parsing in `GitRepository.cs` and `GitRepository.Diff.cs`). No process and
//! no libgit2 here.

use crate::model::*;
use crate::native_write::stand::Stand;
use crate::process::{full_path, git_error};
use crate::ref_store::{Pseudo, pseudo_is_set};
use anyhow::Result;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Appended to a field or line longer than the caller's limit (C#: `GitProcess.ShortenedLineMarker`).
pub(crate) const SHORTENED_LINE_MARKER: &str = "  [line shortened]";

/// C#: `Lines`: split at `\n` or `\r\n`, empty entries removed.
pub(crate) fn lines(output: &str) -> Vec<&str> {
    output.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).collect()
}

/// Cuts `text` to `limit` characters and marks it (C#: `SplitOutputAsync`'s `FinishSegment`).
pub(crate) fn limit_field(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}{}", &text[..end], SHORTENED_LINE_MARKER),
        None => text.to_string(),
    }
}

/// C#: `ShortBranch`.
fn short_branch(branch: Option<&str>) -> Option<String> {
    branch.map(|b| b.strip_prefix("refs/heads/").unwrap_or(b).to_string())
}

/// C#: the output of `git worktree list --porcelain -z`.
pub(crate) fn parse_worktrees(output: &str) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = Vec::new();
    let mut fields: Vec<(String, String)> = Vec::new();
    for field in output.split('\0') {
        if field.is_empty() {
            let get = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
            let has = |name: &str| fields.iter().any(|(k, _)| k == name);
            if let Some(path) = get("worktree") {
                let is_main = worktrees.is_empty();
                worktrees.push(Worktree {
                    path: full_path(path),
                    head: get("HEAD"),
                    branch: short_branch(get("branch").as_deref()),
                    is_main,
                    is_bare: has("bare"),
                    is_detached: has("detached"),
                    is_locked: has("locked"),
                    lock_reason: get("locked"),
                    is_prunable: has("prunable"),
                    prune_reason: get("prunable"),
                    removal_pending: false,
                });
            }
            fields.clear();
            continue;
        }
        let (key, value) = match field.find(' ') {
            Some(space) => (field[..space].to_string(), field[space + 1..].to_string()),
            None => (field.to_string(), String::new()),
        };
        // A later field replaces an earlier one of the same name (a dictionary in C#).
        fields.retain(|(k, _)| *k != key);
        fields.push((key, value));
    }
    worktrees
}

/// C#: `ListBranchesAsync`'s parsing of `%(refname)%00%(worktreepath)`.
pub(crate) fn parse_branches(output: &str) -> Vec<BranchReference> {
    lines(output)
        .into_iter()
        .filter_map(|line| {
            let (name, worktree) = line.split_once('\0')?;
            let name = name.strip_prefix("refs/heads/")?;
            Some(BranchReference {
                name: name.to_string(),
                worktree_path: if worktree.is_empty() { None } else { Some(full_path(worktree)) },
            })
        })
        .collect()
}

/// C#: `ParseStatus` for `git status --porcelain=v2 --branch -z`.
pub(crate) fn parse_status(text: &str, operation: Option<String>) -> Result<RepositoryStatus> {
    let mut changes: Vec<Change> = Vec::new();
    let entries: Vec<&str> = text.split('\0').collect();
    let (mut head, mut branch, mut upstream) = (None, None, None);
    let (mut ahead, mut behind) = (0u32, 0u32);
    let mut index = 0;
    while index < entries.len() {
        let entry = entries[index];
        if let Some(value) = entry.strip_prefix("# branch.oid ") {
            head = if value == "(initial)" { None } else { Some(value.to_string()) };
        } else if let Some(value) = entry.strip_prefix("# branch.head ") {
            branch = if value == "(detached)" { None } else { Some(value.to_string()) };
        } else if let Some(value) = entry.strip_prefix("# branch.upstream ") {
            upstream = Some(value.to_string());
        } else if let Some(value) = entry.strip_prefix("# branch.ab ") {
            let invalid = || anyhow::anyhow!("Git reported an unreadable branch comparison.");
            let (left, right) = value.split_once(' ').ok_or_else(invalid)?;
            let count = |text: &str, sign: char| -> Result<u32> {
                let digits = text.strip_prefix(sign).ok_or_else(invalid)?;
                if !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid());
                }
                digits.parse().map_err(|_| invalid())
            };
            ahead = count(left, '+')?;
            behind = count(right, '-')?;
        } else if let Some(path) = entry.strip_prefix("? ") {
            changes.push(Change {
                path: path.to_string(),
                old_path: None,
                index_code: '?',
                worktree_code: '?',
                is_untracked: true,
                is_unmerged: false,
                is_submodule: false,
                changed_inside: false,
                commit_moved: false,
                head_object: None,
                index_object: None,
            });
        } else if matches!(entry.chars().next(), Some('1' | '2' | 'u')) {
            let kind = entry.chars().next().unwrap();
            let count = match kind {
                '1' => 9,
                '2' => 10,
                _ => 11,
            };
            let fields: Vec<&str> = entry.splitn(count, ' ').collect();
            if fields.len() != count || fields[1].chars().count() != 2 {
                return Err(git_error("Git returned an unsupported status record.", -1));
            }
            let old_path = if kind == '2' && index + 1 < entries.len() {
                index += 1;
                Some(entries[index].to_string())
            } else {
                None
            };
            let mut codes = fields[1].chars();
            // <sub>: "N..." for a file; "S<c><m><u>" for a submodule (commit moved, modified, untracked content).
            let flags: Vec<char> = fields[2].chars().collect();
            let (moved, modified, untracked) = match flags.as_slice() {
                ['S', moved, modified, untracked] => (*moved, *modified, *untracked),
                _ => ('.', '.', '.'),
            };
            let is_submodule = fields[2].starts_with('S');
            // "1 XY sub mH mI mW hH hI path": the commits HEAD and the index record (all zeros when absent).
            let (head_object, index_object) = if is_submodule && kind == '1' {
                (object_or_none(fields[6]), object_or_none(fields[7]))
            } else {
                (None, None)
            };
            changes.push(Change {
                path: fields[fields.len() - 1].to_string(),
                old_path,
                index_code: codes.next().unwrap(),
                worktree_code: codes.next().unwrap(),
                is_untracked: false,
                is_unmerged: kind == 'u',
                is_submodule,
                changed_inside: modified == 'M' || untracked == 'U',
                commit_moved: moved == 'C',
                head_object,
                index_object,
            });
        }
        index += 1;
    }
    Ok(RepositoryStatus {
        head,
        branch,
        upstream,
        ahead,
        behind,
        changes,
        operation,
        merge_heads: Vec::new(),
        submodule_content: true,
        unread: Vec::new(),
        refused: None,
        notes: Vec::new(),
    })
}

/// An object ID from a status record, or `None` for Git's all-zeros "none". C#: `ObjectOrNull`.
fn object_or_none(id: &str) -> Option<String> {
    (matches!(id.len(), 40 | 64) && id.chars().any(|c| c != '0')).then(|| id.to_string())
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
        crate::process::git_error(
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
    crate::process::git_error(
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

/// The log format of History: `%H%x00%P%x00%an%x00%aI%x00%s`, NUL separated by `-z`.
pub(crate) fn parse_history(output: &str) -> Vec<Commit> {
    let fields: Vec<&str> = output.split('\0').collect();
    fields
        .as_chunks::<5>()
        .0
        .iter()
        .map(|record| Commit {
            id: limit_field(record[0], 8192),
            parents: record[1].split(' ').filter(|p| !p.is_empty()).map(str::to_string).collect(),
            author: limit_field(record[2], 8192),
            date: limit_field(record[3], 8192),
            subject: limit_field(record[4], 8192),
        })
        .collect()
}

/// C#: `ListCommitFilesWithProcessAsync`'s parsing of `--name-status -z`.
pub(crate) fn parse_name_status(output: &str) -> Vec<CommitFile> {
    let fields: Vec<&str> = output.split('\0').collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index + 1 < fields.len() && !fields[index].is_empty() {
        let code = fields[index].chars().next().unwrap();
        index += 1;
        let first = fields[index];
        index += 1;
        if matches!(code, 'R' | 'C') && index < fields.len() {
            files.push(CommitFile { path: fields[index].to_string(), old_path: Some(first.to_string()), code });
            index += 1;
        } else {
            files.push(CommitFile { path: first.to_string(), old_path: None, code });
        }
    }
    files
}

/// C#: `ParsePatchAsync` over the lines of a patch.
pub(crate) fn parse_patch(lines: &[String]) -> Vec<PatchLine> {
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let (mut old_remaining, mut new_remaining) = (0u32, 0u32);
    let mut result = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some((old_start, old_count, new_start, new_count)) = hunk_header(line) {
            old_line = old_start;
            old_remaining = old_count.unwrap_or(1);
            new_line = new_start;
            new_remaining = new_count.unwrap_or(1);
            result.push(PatchLine { text: line.clone(), kind: PatchLineKind::Hunk, old_line: None, new_line: None });
        } else if !line.is_empty() && (old_remaining > 0 || new_remaining > 0) {
            match line.as_bytes()[0] {
                b'+' => {
                    new_remaining = new_remaining.saturating_sub(1);
                    result.push(PatchLine {
                        text: line.clone(),
                        kind: PatchLineKind::Added,
                        old_line: None,
                        new_line: Some(new_line),
                    });
                    new_line += 1;
                }
                b'-' => {
                    old_remaining = old_remaining.saturating_sub(1);
                    result.push(PatchLine {
                        text: line.clone(),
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
                        text: line.clone(),
                        kind: PatchLineKind::Context,
                        old_line: Some(old_line),
                        new_line: Some(new_line),
                    });
                    old_line += 1;
                    new_line += 1;
                }
                _ => result.push(PatchLine {
                    text: line.clone(),
                    kind: PatchLineKind::Plain,
                    old_line: None,
                    new_line: None,
                }),
            }
        } else {
            let kind = if line.starts_with('\\') { PatchLineKind::Plain } else { PatchLineKind::Header };
            result.push(PatchLine { text: line.clone(), kind, old_line: None, new_line: None });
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
pub(crate) fn split_patch_lines(output: &str, limit: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for segment in output.split('\n') {
        lines.push(limit_field(segment, limit));
    }
    if output.ends_with('\n') || output.is_empty() {
        lines.pop();
    }
    lines
}

/// C#: a full 40 or 64 hex digit object ID (`EnsureObjectId`).
pub(crate) fn is_object_id(value: &str) -> bool {
    // id-lint: a whole id of either format
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn ensure_object_id(value: &str) -> Result<()> {
    if is_object_id(value) { Ok(()) } else { Err(anyhow::anyhow!("A full Git object ID is required.")) }
}

/// `git rev-parse` output paths: `Path.GetFullPath` of each value.
pub(crate) fn path_of(value: &str) -> PathBuf {
    full_path(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_distance_requires_two_signed_counts() {
        let status = parse_status("# branch.ab +12 -3\0", None).unwrap();
        assert_eq!((status.ahead, status.behind), (12, 3));
        for value in ["+1 -", "+1", "+0 -0 extra", "-1 +2", "+2 -4294967296", "+? -?"] {
            assert!(parse_status(&format!("# branch.ab {value}\0"), None).is_err(), "{value}");
        }
    }
}
