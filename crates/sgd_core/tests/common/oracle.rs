//! What Git itself answers, for the twin tests: each function asks the Git program for plain output and reads it here.
//! The readers know nothing of the engine's parser, so a fault in that cannot hide on both sides.
#![allow(dead_code)]

use super::command;
use sgd_core::{
    BranchReference, BranchTip, Change, Commit, CommitFile, DiffKind, DiffRequest, GitCommitRange, GitSyncTips,
    Identity, PatchLine, PatchLineKind, Remote, RemoteRewrite, RepositoryLocation, RepositoryStatus, SequencerStep,
    StreamPage, SubmoduleCommits, UnpushedCommits, Worktree,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The bytes `git <args>` prints in `directory`; what it says on failing.
fn answer(directory: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    answer_with(directory, &[], args)
}

fn answer_with(directory: &Path, variables: &[(&str, &str)], args: &[&str]) -> Result<Vec<u8>, String> {
    let mut git = command();
    let output = git.envs(variables.iter().copied()).current_dir(directory).args(args).output().expect("start git");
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

/// The first line `git <args>` prints in `directory`, None where Git ends with a failure.
fn line(directory: &Path, args: &[&str]) -> Option<String> {
    let found = answer(directory, args).ok()?;
    Some(String::from_utf8_lossy(&found).trim_end().to_string())
}

/// Where Git finds the repository `folder` is in, with `variables` set; None where Git does not open it or has no
/// working folder.
pub fn location(folder: &Path, variables: &[(&str, &str)]) -> Option<RepositoryLocation> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir", "--absolute-git-dir"];
    let args = [&args[..], &["--is-bare-repository", "--show-toplevel"]].concat();
    let found = String::from_utf8(answer_with(folder, variables, &args).ok()?).expect("paths in text");
    let found: Vec<&str> = found.lines().collect();
    let [common, git, bare, top] = found[..] else { return None };
    Some(RepositoryLocation {
        common_directory: as_the_system_writes(common),
        git_directory: as_the_system_writes(git),
        worktree_path: Some(as_the_system_writes(top)),
        is_bare: bare == "true",
    })
}

/// The lines of `git for-each-ref` over `under`, sorted by name, each split at the NULs of `format`.
fn references(directory: &Path, format: &str, under: &[&str]) -> Vec<Vec<String>> {
    let format = format!("--format={format}");
    let args = [&["for-each-ref", "--sort=refname", &format][..], under].concat();
    let found = answer(directory, &args).expect("for-each-ref");
    String::from_utf8_lossy(&found).lines().map(|line| line.split('\0').map(str::to_string).collect()).collect()
}

/// A path that Git printed, spelled as the engine gives it: Git writes `C:/a/b` on Windows. (Two such paths are equal, but
/// not their texts, which many tests compare.)
fn as_the_system_writes(path: &str) -> PathBuf {
    if cfg!(windows) { PathBuf::from(path.replace('/', "\\")) } else { PathBuf::from(path) }
}

fn folder(path: &str) -> Option<PathBuf> {
    (!path.is_empty()).then(|| as_the_system_writes(path))
}

/// The local branches and the folder each is checked out in.
pub fn branches(directory: &Path) -> Vec<BranchReference> {
    references(directory, "%(refname)%00%(worktreepath)", &["refs/heads/"])
        .into_iter()
        .map(|fields| BranchReference {
            name: fields[0].strip_prefix("refs/heads/").expect("a branch").to_string(),
            worktree_path: folder(&fields[1]),
        })
        .collect()
}

/// The local branches, then the remote-tracking ones, with their commits; symbolic references are left out.
pub fn branch_tips(directory: &Path) -> Vec<BranchTip> {
    let format = "%(refname)%00%(objectname)%00%(worktreepath)%00%(symref)";
    let mut tips: Vec<BranchTip> = references(directory, format, &["refs/heads/", "refs/remotes/"])
        .into_iter()
        .filter(|fields| fields[3].is_empty())
        .map(|fields| {
            let is_remote = fields[0].starts_with("refs/remotes/");
            let prefix = if is_remote { "refs/remotes/" } else { "refs/heads/" };
            BranchTip {
                name: fields[0].strip_prefix(prefix).expect("a branch").to_string(),
                reference: fields[0].clone(),
                tip: fields[1].clone(),
                is_remote,
                worktree_path: folder(&fields[2]),
            }
        })
        .collect();
    tips.sort_by_key(|tip| tip.is_remote);
    tips
}

/// `git worktree list`: the main one first.
pub fn worktrees(directory: &Path) -> Vec<Worktree> {
    let found = answer(directory, &["worktree", "list", "--porcelain", "-z"]).expect("worktree list");
    let found = String::from_utf8_lossy(&found);
    let mut worktrees = Vec::new();
    for record in found.split("\0\0").filter(|record| !record.is_empty()) {
        let lines: Vec<(&str, &str)> =
            record.split('\0').map(|line| line.split_once(' ').unwrap_or((line, ""))).collect();
        let get = |name: &str| lines.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string());
        let branch = get("branch").map(|name| name.strip_prefix("refs/heads/").unwrap_or(&name).to_string());
        worktrees.push(Worktree {
            path: as_the_system_writes(&get("worktree").expect("a path")),
            head: get("HEAD"),
            branch,
            is_main: worktrees.is_empty(),
            is_bare: get("bare").is_some(),
            is_detached: get("detached").is_some(),
            is_locked: get("locked").is_some(),
            lock_reason: get("locked"),
            is_prunable: get("prunable").is_some(),
            prune_reason: get("prunable"),
            removal_pending: false,
        });
    }
    worktrees
}

/// The names of the remotes, sorted.
pub fn remote_names(directory: &Path) -> Vec<String> {
    let found = answer(directory, &["remote"]).expect("git remote");
    let mut names: Vec<String> = String::from_utf8_lossy(&found).lines().map(str::to_string).collect();
    names.sort();
    names
}

/// The first address of the remote `name`, without the user of an HTTP(S) address, which is given as the account
/// (the addresses of the tests have nothing encoded in it). None where there is no such remote.
pub fn remote(directory: &Path, name: &str) -> Option<Remote> {
    let found = answer(directory, &["config", "--null", "--get-all", &format!("remote.{name}.url")]).ok()?;
    let address = fields(&found).into_iter().next()?;
    let web = address.split_once("://").filter(|(scheme, _)| ["http", "https"].contains(scheme));
    let user = web.and_then(|(scheme, rest)| {
        let (user, server) = rest.split_once('/').map_or(rest, |(server, _)| server).split_once('@')?;
        Some((user.split(':').next().unwrap_or("").to_string(), format!("{scheme}://{server}")))
    });
    let (url, account) = match user {
        Some((account, start)) => {
            let after = address.split_once("://").expect("a scheme").1;
            let path = after.find('/').map_or("", |slash| &after[slash..]);
            (format!("{start}{path}"), account)
        }
        None => (address.clone(), String::new()),
    };
    Some(Remote { name: name.to_string(), url, account })
}

/// What a rewrite of `branch` to `commit` on its remote is prepared from, by the app's rule (the branch tracks a
/// remote branch that was fetched, at most 5 commits on either side, one push address). None where the rule refuses.
pub fn rewrite(directory: &Path, branch: &str, commit: &str) -> Option<RemoteRewrite> {
    let format = "%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)";
    let fields = references(directory, format, &[&format!("refs/heads/{branch}")]).into_iter().next()?;
    let [remote, remote_ref, tracking] = &fields[..] else { return None };
    if remote.is_empty() || remote == "." {
        return None;
    }
    let expected = line(directory, &["rev-parse", "--verify", "--quiet", &format!("{tracking}^{{commit}}")])?;
    let range = format!("{commit}...{expected}");
    let counts = line(directory, &["rev-list", "--left-right", "--count", &range, "--"])?;
    if counts.split_whitespace().any(|count| count.parse::<u32>().expect("a count") > 5) {
        return None;
    }
    let urls = line(directory, &["remote", "get-url", "--push", "--all", "--", remote])?;
    if urls.lines().count() != 1 {
        return None;
    }
    Some(RemoteRewrite {
        branch: branch.to_string(),
        local_commit: commit.to_string(),
        remote: remote.clone(),
        remote_ref: remote_ref.clone(),
        expected_remote_commit: expected,
        push_url: urls,
    })
}

/// The whole message of each of `commits`, without its last line ends; None where one of them is not a commit.
pub fn messages(directory: &Path, commits: &[String]) -> Option<Vec<String>> {
    commits
        .iter()
        .map(|commit| {
            let args = ["log", "--no-walk", "--no-notes", "--no-show-signature", "--encoding=UTF-8", "--format=%B"];
            let found = answer(directory, &[&args[..], &[commit, "--"]].concat()).ok()?;
            Some(String::from_utf8_lossy(&found).trim_end_matches(['\r', '\n']).to_string())
        })
        .collect()
}

/// The commits `tip` has and `head` lacks, leaving out those whose change `head` has as well (cherry marks); without
/// a `head`, all of `tip`'s.
pub fn missing(directory: &Path, head: Option<&str>, tip: &str) -> BTreeSet<String> {
    let args = match head {
        Some(head) => vec!["rev-list".into(), "--cherry-mark".into(), "--right-only".into(), format!("{head}...{tip}")],
        None => vec!["rev-list".into(), tip.to_string()],
    };
    let args: Vec<&str> = args.iter().map(String::as_str).chain(["--"]).collect();
    let found = answer(directory, &args).expect("rev-list");
    let lines = String::from_utf8_lossy(&found).into_owned();
    let lines = lines.lines().filter_map(|line| match head {
        Some(_) => line.strip_prefix('+'),
        None => Some(line),
    });
    lines.map(str::to_string).collect()
}

/// The filter, or the diff driver with a text conversion, that keeps lines of `path` from being staged one by one.
pub fn line_blocker(directory: &Path, path: &str) -> Option<String> {
    let found = answer(directory, &["check-attr", "-z", "filter", "diff", "--", path]).expect("check-attr");
    let fields = fields(&found);
    let named = |value: &str| !matches!(value, "unspecified" | "unset" | "set" | "");
    let converts = |driver: &str| line(directory, &["config", "--get", &format!("diff.{driver}.textconv")]).is_some();
    fields.chunks(3).find_map(|record| {
        let (attribute, value) = (record[1].as_str(), record[2].as_str());
        let blocks = named(value) && (attribute == "filter" || converts(value));
        blocks.then(|| value.to_string())
    })
}

/// What Git's files and history say of a cherry-pick in progress: the commit it stopped on, the one being picked, the
/// steps after it, the commits made since the start (oldest first), where it started, and its options: whether `-x` is
/// recorded, the parent that a merge is compared with, and whether nothing is committed.
pub struct Pick {
    pub pick_head: Option<String>,
    pub current: Option<Commit>,
    pub remaining: Vec<SequencerStep>,
    pub applied: Vec<Commit>,
    pub original_head: Option<String>,
    pub record_origin: bool,
    pub mainline: Option<u32>,
    pub no_commit: bool,
}

/// None where no cherry-pick is in progress.
pub fn cherry_pick(directory: &Path) -> Option<Pick> {
    let git = PathBuf::from(line(directory, &["rev-parse", "--absolute-git-dir"])?);
    let read = |name: &str| std::fs::read_to_string(git.join(name)).ok();
    let pick_head = id(directory, "CHERRY_PICK_HEAD");
    let todo = read("sequencer/todo");
    if pick_head.is_none() && todo.is_none() {
        return None;
    }
    let steps: Vec<SequencerStep> = todo
        .unwrap_or_default()
        .lines()
        .filter_map(|step| step.strip_prefix("pick "))
        .map(|step| {
            let (id, subject) = step.split_once(' ').unwrap_or((step, ""));
            // (a newer Git writes the subject as a comment)
            SequencerStep { id: id.to_string(), subject: subject.strip_prefix("# ").unwrap_or(subject).to_string() }
        })
        .collect();
    let current_id = pick_head.clone().or_else(|| steps.first().map(|step| step.id.clone()));
    let current = current_id.and_then(|commit| log(directory, &["--no-walk", &commit]).ok()?.into_iter().next());
    let is_current = |step: &SequencerStep| current.as_ref().is_some_and(|commit| commit.id.starts_with(&step.id));
    let remaining = steps.into_iter().filter(|step| !is_current(step)).collect();
    let original_head = read("sequencer/head").map(|text| text.trim().to_string());
    let applied = original_head
        .as_ref()
        .map(|start| log(directory, &["--reverse", &format!("{start}..HEAD")]).expect("the applied commits"))
        .unwrap_or_default();
    let said = |name: &str, words: &str| read(name).is_some_and(|text| text.contains(words));
    let record_origin =
        said("sequencer/opts", "record-origin = true") || said("MERGE_MSG", "(cherry picked from commit ");
    // (the options are kept as a file of settings)
    let options = git.join("sequencer/opts").to_string_lossy().into_owned();
    let option = |kind: &str, name: &str| line(directory, &["config", "--file", &options, kind, "--get", name]);
    let mainline = option("--type=int", "options.mainline").map(|parent| parent.parse().expect("a parent's number"));
    let no_commit = option("--type=bool", "options.no-commit").as_deref() == Some("true");
    Some(Pick { pick_head, current, remaining, applied, original_head, record_origin, mainline, no_commit })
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

/// The bytes of the comparison `request` asks about, as Git writes them in the request's folder, with every option
/// given that a setting could turn another way. `shown`: for display, where `diff.suppressBlankEmpty` is off too (a
/// saved patch keeps the person's setting).
pub fn diff(request: &DiffRequest, shown: bool) -> Result<Vec<u8>, String> {
    let mut args = vec!["--no-pager", "--literal-pathspecs", "-c", "color.ui=false", "-c", "core.quotepath=false"];
    if shown {
        args.extend(["-c", "diff.suppressBlankEmpty=false"]);
    }
    let (commit, parent) = (request.commit.as_deref().unwrap_or(""), request.parent.as_deref());
    match request.kind {
        DiffKind::Commit if parent.is_none() => args.extend(["diff-tree", "--root", "--no-commit-id", "-r", "-p"]),
        DiffKind::Index => args.extend(["diff", "--cached"]),
        DiffKind::Untracked => args.extend(["diff", "--no-index"]),
        _ => args.push("diff"),
    }
    args.extend(["--no-color", "--no-ext-diff", "--no-textconv", "--no-relative", "--diff-algorithm=myers"]);
    args.extend(["--src-prefix=a/", "--dst-prefix=b/", "--submodule=short", "-M", "-l500"]);
    args.extend(["--output-indicator-new=+", "--output-indicator-old=-", "--output-indicator-context= "]);
    args.push(if request.full_context { "--unified=1000000" } else { "--unified=3" });
    if request.ignore_whitespace {
        args.push("--ignore-all-space");
    }
    match request.kind {
        DiffKind::Commit => args.extend(parent.into_iter().chain([commit])),
        // (an unmerged file against HEAD, where the conflict markers are added lines; plain `diff` combines the sides)
        DiffKind::Conflict => args.push("HEAD"),
        _ => {}
    }
    args.push("--");
    if request.kind == DiffKind::Untracked {
        args.push("/dev/null");
    } else if let Some(old) = request.old_path.as_deref().filter(|old| *old != request.path) {
        args.push(old);
    }
    args.push(&request.path);
    let output = command()
        .current_dir(&request.directory)
        .args(&args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .expect("start git");
    // (a comparison with nothing ends with 1 when the two differ)
    let differs = request.kind == DiffKind::Untracked && output.status.code() == Some(1);
    if output.status.success() || differs {
        Ok(output.stdout)
    } else {
        Err(format!("git {args:?}: {}: {}", output.status, String::from_utf8_lossy(&output.stderr)))
    }
}

/// The lines of a patch with their kinds and their numbers in the two files. A hunk goes on to the next hunk or file.
pub fn patch_lines(patch: &[u8]) -> Vec<PatchLine> {
    let text = String::from_utf8_lossy(patch);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    if text.is_empty() {
        return Vec::new();
    }
    // the numbers the next line has on each side; None before a file's first hunk
    let mut at: Option<(u32, u32)> = None;
    let start = |range: &str| range.split(',').next().expect("a number").parse::<u32>().expect("a number");
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let (mut old_line, mut new_line) = (None, None);
        let kind = if let Some(ranges) = line.strip_prefix("@@ -") {
            let (old, rest) = ranges.split_once(" +").expect("a hunk header");
            let new = rest.split_once(" @@").expect("a hunk header").0;
            at = Some((start(old), start(new)));
            PatchLineKind::Hunk
        } else if line.starts_with("diff --git ") {
            at = None;
            PatchLineKind::Header
        } else if let Some((old, new)) = at.as_mut() {
            match line.as_bytes().first() {
                Some(b'+') => {
                    new_line = Some(*new);
                    *new += 1;
                    PatchLineKind::Added
                }
                Some(b'-') => {
                    old_line = Some(*old);
                    *old += 1;
                    PatchLineKind::Removed
                }
                Some(b' ') => {
                    (old_line, new_line) = (Some(*old), Some(*new));
                    *old += 1;
                    *new += 1;
                    PatchLineKind::Context
                }
                _ => PatchLineKind::Plain,
            }
        } else if line.starts_with('\\') {
            PatchLineKind::Plain
        } else {
            PatchLineKind::Header
        };
        lines.push(PatchLine { text: line.to_string(), kind, old_line, new_line });
    }
    lines
}

/// The lines Git shows for `request`.
pub fn patch(request: &DiffRequest) -> Result<Vec<PatchLine>, String> {
    diff(request, true).map(|bytes| patch_lines(&bytes))
}

/// The status as `git status` reads it, looking inside every submodule.
pub fn recursive_status(directory: &Path) -> Result<RepositoryStatus, String> {
    status_in(directory, &[], false)
}

/// The status the workspace shows: what changed inside a submodule is left out (`submodule_content` false), unless a
/// setting of the checkout has an `ignore` rule, where Git's own answer is read in full.
pub fn workspace_status(directory: &Path) -> Result<RepositoryStatus, String> {
    status_in(directory, &[], true)
}

/// The rows of [`workspace_status`] alone.
pub fn status_changes(directory: &Path) -> Result<Vec<Change>, String> {
    workspace_status(directory).map(|status| status.changes)
}

/// Either of the two, with `variables` set for every Git process (a configuration file of the test's own).
/// `status.renames` is left to the checkout: the engine follows it too.
pub fn status_in(directory: &Path, variables: &[(&str, &str)], workspace: bool) -> Result<RepositoryStatus, String> {
    let answer = |args: &[&str]| answer_with(directory, variables, args);
    let rule = ["--get-regexp", r"^(diff\.ignoresubmodules|submodule\..*\.ignore)$"];
    let has_rule = |file: &[&str]| answer(&[&["config"], file, &rule[..]].concat()).is_ok();
    // (a .gitmodules that cannot be read may hold a rule: the whole status then, as the app reads it)
    let modules = directory.join(".gitmodules");
    let full = !workspace
        || has_rule(&[])
        || (modules.is_file() && (std::fs::read(&modules).is_err() || has_rule(&["--file", ".gitmodules"])));
    let mut args = vec![
        "--no-optional-locks",
        "status",
        "--porcelain=v2",
        "--branch",
        "--ahead-behind",
        "--untracked-files=all",
        "-z",
    ];
    if !full {
        args.push("--ignore-submodules=dirty");
    }
    let fields = fields(&answer(&args)?);
    let mut fields = fields.iter();
    let mut changes = Vec::new();
    let (mut head, mut branch, mut upstream, mut ahead, mut behind) = (None, None, None, 0, 0);
    while let Some(record) = fields.next() {
        if let Some(line) = record.strip_prefix("# ") {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            match name {
                "branch.oid" => head = (value != "(initial)").then(|| value.to_string()),
                "branch.head" => branch = (value != "(detached)").then(|| value.to_string()),
                "branch.upstream" => upstream = Some(value.to_string()),
                "branch.ab" => {
                    let count = |text: &str| text[1..].parse::<u32>().map_err(|_| format!("counts: {value}"));
                    let (left, right) = value.split_once(' ').ok_or_else(|| format!("counts: {value}"))?;
                    (ahead, behind) = (count(left)?, count(right)?);
                }
                _ => {}
            }
            continue;
        }
        let kind = record.chars().next().unwrap_or(' ');
        if kind == '?' {
            changes.push(Change {
                path: record[2..].to_string(),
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
            continue;
        }
        // "1 XY sub mH mI mW hH hI path"; "2 ... score path" and the old path next; "u XY sub m1 m2 m3 mW h1 h2 h3 path"
        let count = match kind {
            '1' => 9,
            '2' => 10,
            'u' => 11,
            _ => return Err(format!("an unexpected status record: {record}")),
        };
        let parts: Vec<&str> = record.splitn(count, ' ').collect();
        let codes: Vec<char> = parts[1].chars().collect();
        let inside: Vec<char> = parts[2].chars().collect();
        let is_submodule = inside[0] == 'S';
        let object = |at: usize| {
            (is_submodule && kind == '1' && parts[at].bytes().any(|byte| byte != b'0')).then(|| parts[at].to_string())
        };
        changes.push(Change {
            path: parts[count - 1].to_string(),
            old_path: if kind == '2' { fields.next().cloned() } else { None },
            index_code: codes[0],
            worktree_code: codes[1],
            is_untracked: false,
            is_unmerged: kind == 'u',
            is_submodule,
            changed_inside: is_submodule && (inside[2] == 'M' || inside[3] == 'U'),
            commit_moved: is_submodule && inside[1] == 'C',
            head_object: object(6),
            index_object: object(7),
        });
    }
    let (operation, merge_heads) = in_progress(directory, variables)?;
    Ok(RepositoryStatus {
        head,
        branch,
        upstream,
        ahead,
        behind,
        changes,
        operation,
        merge_heads,
        submodule_content: full,
        unread: Vec::new(),
        refused: None,
        notes: Vec::new(),
    })
}

/// The operation the files in the checkout's Git folder say is in progress, in the app's words, and the commits of a
/// merge in progress.
fn in_progress(directory: &Path, variables: &[(&str, &str)]) -> Result<(Option<String>, Vec<String>), String> {
    let folder = answer_with(directory, variables, &["rev-parse", "--absolute-git-dir"])?;
    let folder = PathBuf::from(String::from_utf8_lossy(&folder).trim_end());
    let exists = |name: &str| folder.join(name).exists();
    let is_set = |name: &str| answer_with(directory, variables, &["rev-parse", "--verify", "--quiet", name]).is_ok();
    let todo = std::fs::read_to_string(folder.join("sequencer/todo")).unwrap_or_default();
    let command = todo.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'));
    let merge_heads: Vec<String> = std::fs::read_to_string(folder.join("MERGE_HEAD"))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let words = if exists("rebase-merge") || exists("rebase-apply") {
        "Rebase or patch application in progress"
    } else if exists("MERGE_HEAD") {
        "Merge in progress"
    } else if is_set("CHERRY_PICK_HEAD") {
        "Cherry-pick in progress"
    } else if is_set("REVERT_HEAD") {
        "Revert in progress"
    } else {
        match command.and_then(|line| line.split(' ').next()) {
            Some("revert" | "r") => "Revert in progress",
            Some(_) => "Cherry-pick in progress",
            None => return Ok((None, merge_heads)),
        }
    };
    let merging = words == "Merge in progress";
    Ok((Some(words.to_string()), if merging { merge_heads } else { Vec::new() }))
}

/// The `number`th page (from 0) of `size` commits of `git log <args>`, and whether one more follows.
pub fn page(directory: &Path, args: &[&str], number: usize, size: usize) -> StreamPage<Commit> {
    let (skip, max) = (format!("--skip={}", number * size), format!("--max-count={}", size + 1));
    // (`args` come last: a `--max-count` of theirs wins)
    let mut items = log(directory, &[&[skip.as_str(), max.as_str()][..], args].concat()).expect("log");
    let has_next = items.len() > size;
    items.truncate(size);
    StreamPage { number, items, has_next }
}

/// The number `git rev-list --count <args>` prints.
pub fn count(directory: &Path, args: &[&str]) -> Option<usize> {
    let found = line(directory, &[&["rev-list", "--count"][..], args, &["--"]].concat())?;
    Some(found.parse().expect("a number"))
}

/// HEAD's commit and its upstream's.
pub fn sync_tips(directory: &Path) -> GitSyncTips {
    GitSyncTips { head: id(directory, "HEAD^{commit}"), upstream: id(directory, "@{upstream}^{commit}") }
}

/// Up to `limit` of the commits of `args` (a range), and how many it holds.
fn range_of(directory: &Path, tips: GitSyncTips, args: &[&str], limit: usize) -> GitCommitRange {
    let max = format!("--max-count={limit}");
    let commits = log(directory, &[&[max.as_str()][..], args].concat()).expect("log");
    let count = count(directory, args).expect("rev-list");
    GitCommitRange { head: tips.head, upstream: tips.upstream, commits, count }
}

/// The commits of the upstream that HEAD lacks, newest first; no commits where one of the two is not there.
pub fn incoming(directory: &Path, limit: usize) -> GitCommitRange {
    let tips = sync_tips(directory);
    match (tips.head.clone(), tips.upstream.clone()) {
        (Some(head), Some(upstream)) => range_of(directory, tips, &[&format!("{head}..{upstream}")], limit),
        _ => GitCommitRange { head: tips.head, upstream: tips.upstream, ..Default::default() },
    }
}

/// The commits of HEAD that its upstream lacks.
pub fn outgoing(directory: &Path, limit: usize) -> GitCommitRange {
    let tips = sync_tips(directory);
    match (tips.head.clone(), tips.upstream.clone()) {
        (Some(head), Some(upstream)) => range_of(directory, tips, &[&format!("{upstream}..{head}")], limit),
        _ => GitCommitRange { head: tips.head, upstream: tips.upstream, ..Default::default() },
    }
}

/// The ids of [`outgoing`], as `rev-list` lists them, and whether there are more than `limit`.
pub fn unpushed(directory: &Path, limit: usize) -> UnpushedCommits {
    let max = format!("--max-count={}", limit + 1);
    let found = answer(directory, &["rev-list", &max, "@{upstream}..HEAD", "--"]).unwrap_or_default();
    let mut ids: Vec<String> = String::from_utf8_lossy(&found).lines().map(str::to_string).collect();
    let truncated = ids.len() > limit;
    ids.truncate(limit);
    UnpushedCommits { ids, truncated }
}

/// `user.name` and `user.email` as Git reads them here; None where neither is set.
pub fn identity(directory: &Path) -> Option<Identity> {
    let get = |key: &str| line(directory, &["config", "--includes", "--get", key]).unwrap_or_default();
    let (name, email) = (get("user.name"), get("user.email"));
    (!name.is_empty() || !email.is_empty()).then_some(Identity { name, email })
}

/// The two commits of a submodule and what each has that the other lacks, at most `limit` of them on each side.
pub fn submodule_commits(directory: &Path, from: &str, to: &str, limit: usize) -> SubmoduleCommits {
    let commit = |name: &str| {
        id(directory, &format!("{name}^{{commit}}"))?;
        log(directory, &["--no-walk", name]).expect("the commit").pop()
    };
    let (first, last) = (commit(from), commit(to));
    let mut found = SubmoduleCommits {
        from_missing: first.is_none(),
        to_missing: last.is_none(),
        from: first,
        to: last,
        ahead: 0,
        behind: 0,
        ahead_commits: Vec::new(),
        behind_commits: Vec::new(),
        to_on_remote: None,
    };
    if found.from_missing || found.to_missing || from == to {
        return found;
    }
    let (ahead, behind) = distance(directory, from, to).expect("both commits are there");
    let max = format!("--max-count={limit}");
    let side = |tip: &str, without: &str| log(directory, &[&max, tip, "--not", without]).expect("log");
    (found.ahead, found.behind) = (ahead, behind);
    found.ahead_commits = side(to, from);
    found.behind_commits = side(from, to);
    found.to_on_remote = (ahead > 0).then(|| count(directory, &[to, "--not", "--remotes"]) == Some(0));
    found
}

/// How many commits `to` has that `from` lacks, and the other way round; None where one of them is not there.
pub fn distance(directory: &Path, from: &str, to: &str) -> Option<(usize, usize)> {
    let range = format!("{from}...{to}");
    let found = line(directory, &["rev-list", "--left-right", "--count", &range, "--"])?;
    let mut counts = found.split_whitespace().map(|count| count.parse().expect("a number"));
    let behind = counts.next()?;
    Some((counts.next()?, behind))
}

/// The number of entries of `git status` in the folder of a submodule.
pub fn changes_inside(folder: &Path) -> usize {
    let found = answer(folder, &["status", "--porcelain=v2", "-z", "--no-renames"]).expect("status");
    fields(&found).len()
}
