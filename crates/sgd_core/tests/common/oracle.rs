//! What Git itself answers, for the twin tests: each function asks the Git program for plain output and reads it here.
//! The readers know nothing of the engine's parser, so a fault in that cannot hide on both sides.
#![allow(dead_code)]

use super::command;
use sgd_core::{Commit, CommitFile, GitCommitRange};
use std::path::Path;

/// The bytes `git <args>` prints in `directory`; what it says on failing.
fn answer(directory: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = command().current_dir(directory).args(args).output().expect("start git");
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("git {args:?}: {}: {}", output.status, String::from_utf8_lossy(&output.stderr)))
    }
}

/// The NUL-ended fields of `-z` output, decoded as the app shows text that is not UTF-8.
fn fields(bytes: &[u8]) -> Vec<String> {
    let mut fields: Vec<String> =
        bytes.split(|byte| *byte == 0).map(|field| String::from_utf8_lossy(field).into_owned()).collect();
    if fields.last().is_some_and(String::is_empty) {
        fields.pop();
    }
    fields
}

/// `git log <args> --`: id, parents, author, author date and subject of each commit, in Git's order.
pub fn log(directory: &Path, args: &[&str]) -> Result<Vec<Commit>, String> {
    let mut all = vec![
        "log",
        "-z",
        "--no-notes",
        "--no-show-signature",
        "--encoding=UTF-8",
        "--format=%H%x00%P%x00%an%x00%aI%x00%s",
    ];
    all.extend_from_slice(args);
    all.push("--");
    let fields = fields(&answer(directory, &all)?);
    // (a last subject can be empty, and then the last field was dropped with the end of the output)
    Ok(fields
        .chunks(5)
        .map(|record| Commit {
            id: record[0].clone(),
            parents: record[1].split_whitespace().map(str::to_string).collect(),
            author: record[2].clone(),
            date: record[3].clone(),
            subject: record.get(4).cloned().unwrap_or_default(),
        })
        .collect())
}

/// The files `commit` changes against `parent`; without one, against its first parent, and a first commit against nothing.
/// Renames are found, up to 500 files to pair.
pub fn commit_files(directory: &Path, commit: &str, parent: Option<&str>) -> Result<Vec<CommitFile>, String> {
    let first = match parent {
        Some(parent) => Some(parent.to_string()),
        None => answer(directory, &["rev-parse", "--verify", "--quiet", &format!("{commit}^1")])
            .ok()
            .map(|id| String::from_utf8_lossy(&id).trim().to_string()),
    };
    let mut args = vec!["diff-tree", "--no-commit-id", "-r", "--name-status", "-z", "-M", "-l500"];
    match &first {
        Some(first) => args.extend([first.as_str(), commit]),
        None => args.extend(["--root", commit]),
    }
    args.push("--");
    let mut fields = fields(&answer(directory, &args)?).into_iter();
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        let code = status.chars().next().expect("a status letter");
        let path = fields.next().expect("a path");
        files.push(match code {
            'R' | 'C' => CommitFile { old_path: Some(path), path: fields.next().expect("the new path"), code },
            _ => CommitFile { path, old_path: None, code },
        });
    }
    Ok(files)
}

/// The object `name` leads to, None where Git finds none.
pub fn id(directory: &Path, name: &str) -> Option<String> {
    let found = answer(directory, &["rev-parse", "--verify", "--quiet", name]).ok()?;
    Some(String::from_utf8_lossy(&found).trim().to_string())
}

/// The commits of HEAD that no remote-tracking branch has, at most `limit` of them listed, with HEAD and its upstream.
pub fn unpublished(directory: &Path, limit: usize) -> GitCommitRange {
    let max = format!("--max-count={limit}");
    let count = answer(directory, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).expect("rev-list");
    GitCommitRange {
        head: id(directory, "HEAD^{commit}"),
        upstream: id(directory, "@{upstream}^{commit}"),
        commits: log(directory, &[&max, "HEAD", "--not", "--remotes"]).expect("log"),
        count: String::from_utf8_lossy(&count).trim().parse().expect("a number"),
    }
}

/// The removed and the added lines of `git diff <args>`, without their marks and line ends, in the order of the patch.
/// Everything before a file's first hunk is its header; "\ No newline" lines are left out.
pub fn changed_lines(directory: &Path, args: &[&str]) -> (Vec<String>, Vec<String>) {
    let mut all = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
    all.extend_from_slice(args);
    let patch = answer(directory, &all).expect("git diff");
    let (mut removed, mut added, mut in_hunk) = (Vec::new(), Vec::new(), false);
    for line in patch.split(|byte| *byte == b'\n') {
        if line.starts_with(b"diff --git ") {
            in_hunk = false;
        } else if line.starts_with(b"@@ ") {
            in_hunk = true;
        } else if in_hunk && let Some((mark, text)) = line.split_first() {
            let text = text.strip_suffix(b"\r").unwrap_or(text);
            match mark {
                b'-' => removed.push(String::from_utf8_lossy(text).into_owned()),
                b'+' => added.push(String::from_utf8_lossy(text).into_owned()),
                _ => {}
            }
        }
    }
    (removed, added)
}

/// The content of the blob `spec` names ("<commit>:<path>", ":<path>" for the index), None where Git finds none or it
/// is larger than `limit` bytes.
pub fn blob(directory: &Path, spec: &str, limit: u64) -> Option<Vec<u8>> {
    let size = answer(directory, &["cat-file", "-s", spec]).ok()?;
    if String::from_utf8_lossy(&size).trim().parse::<u64>().expect("a size") > limit {
        return None;
    }
    answer(directory, &["cat-file", "blob", spec]).ok()
}

/// The text of a file as the syntax colouring reads it: a UTF-8 mark is dropped, a UTF-16 mark selects UTF-16, and
/// what then holds a NUL character is no text.
pub fn text(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    (!text.contains('\0')).then_some(text)
}

/// The stashes, newest first: the commit, the subject Git wrote into the reflog and the commit's time.
pub fn stashes(directory: &Path) -> Vec<(String, String, i64)> {
    if id(directory, "refs/stash").is_none() {
        return Vec::new();
    }
    // (`rev-list` leaves the reflog's subject empty, so this is `log`, with a format of its own)
    let args = [
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        "--no-notes",
        "--encoding=UTF-8",
        "--format=%H%x00%gs%x00%ct",
        "refs/stash",
        "--",
    ];
    let output = answer(directory, &args).expect("the stash reflog");
    String::from_utf8_lossy(&output)
        .lines()
        .map(|line| {
            let mut fields = line.split('\0').map(str::to_string);
            let (id, subject, time) = (fields.next(), fields.next(), fields.next());
            let time = time.expect("a time").parse().expect("a number");
            (id.expect("an id"), subject.expect("a subject"), time)
        })
        .collect()
}
