//! The texts and state files of a merge and of a cherry-pick, as Git leaves them, without a Git program and without
//! touching the working folder or the index: the merge message, the `# Conflicts:` hint, the `-x` line of a
//! cherry-pick, the conflict labels and the conflict markers, and the files `MERGE_HEAD`, `MERGE_MSG`, `MERGE_MODE`,
//! `ORIG_HEAD`, `CHERRY_PICK_HEAD` and `AUTO_MERGE`.
//!
//! What the app runs today is `git merge --ff --no-edit -- refs/heads/<source>` and `git cherry-pick [-x]`; these
//! texts are what that leaves, which is why the merge message names the source as `refs/heads/<source>` and the conflict
//! marker names it the same way. The tests compare each text with the real command's.
//!
//! [`refuse_unreproduced_settings`] names every setting that would change one of these texts or make Git do more than
//! is reproduced (rerere, `merge.log`, `merge.suppressDest`, branch descriptions, signing, autostash, ...).

use super::guards;
use super::merge_compute::Algorithm;
use crate::process::{git_error, unsupported_error};
use crate::ref_store::{Pseudo, set_pseudo};
use anyhow::Result;
use git2::{Oid, Repository};
use std::path::Path;

fn setting(config: &git2::Config, key: &str) -> Option<String> {
    config.get_string(key).ok().map(|v| v.trim().to_ascii_lowercase())
}

fn is_true(value: &str) -> bool {
    matches!(value, "true" | "yes" | "on" | "1")
}

/// Refuses, by name and before anything is written, every setting that changes what `git merge` or `git cherry-pick`
/// writes and is not reproduced here.
pub fn refuse_unreproduced_settings(repo: &Repository, operation: &str, current_branch: Option<&str>) -> Result<()> {
    let config = repo.config()?;
    guards::refuse_valueless(
        &config,
        operation,
        &[
            "merge.log",
            "merge.suppressdest",
            "merge.branchdesc",
            "merge.conflictstyle",
            "rerere.enabled",
            "core.commentchar",
        ],
    )?;
    let refused = |what: String| Err(unsupported_error(operation.to_string(), format!("{what}; nothing was changed")));
    // rerere: on when asked for, or when its folder is there and nothing says otherwise
    match setting(&config, "rerere.enabled") {
        Some(value) if is_true(&value) => {
            return refused("rerere.enabled is on, and Git would reuse recorded resolutions".into());
        }
        Some(_) => {}
        None => {
            if repo.commondir().join("rr-cache").is_dir() {
                return refused("the repository has an rr-cache folder, so Git would use rerere".into());
            }
        }
    }
    if setting(&config, "rerere.autoupdate").is_some_and(|v| is_true(&v)) {
        return refused("rerere.autoupdate is on".to_string());
    }
    if let Some(value) = setting(&config, "merge.log")
        && value != "false"
        && value != "no"
        && value != "off"
        && value != "0"
    {
        return refused(format!("merge.log is {value}, which adds a list of commits to the merge message"));
    }
    if config.get_string("merge.suppressdest").is_ok() {
        return refused("merge.suppressDest is set".into());
    }
    if setting(&config, "merge.branchdesc").is_some_and(|v| is_true(&v)) {
        return refused("merge.branchDesc is on, which adds branch descriptions to the merge message".into());
    }
    for key in ["merge.verifysignatures", "merge.autostash", "merge.signoff"] {
        if setting(&config, key).is_some_and(|v| is_true(&v)) {
            return refused(format!("{key} is on"));
        }
    }
    if let Some(style) = setting(&config, "merge.conflictstyle")
        && !matches!(style.as_str(), "merge" | "diff3" | "zdiff3")
    {
        return refused(format!("merge.conflictStyle is {style}"));
    }
    if let Some(branch) = current_branch
        && config.get_string(&format!("branch.{branch}.mergeoptions")).is_ok()
    {
        return refused(format!("branch.{branch}.mergeOptions is set"));
    }
    if let Some((_, reason)) = guards::unsupported_commit_setting(&config)
        && reason.contains("gpgSign")
    {
        return refused(reason);
    }
    if guards::comment_char(&config).is_none() {
        return refused("core.commentChar is not a single character".into());
    }
    Ok(())
}

/// The comment character of the repository's messages.
pub fn comment_character(repo: &Repository) -> u8 {
    repo.config().ok().and_then(|c| guards::comment_char(&c)).unwrap_or(b'#')
}

/// `git merge --ff --no-edit -- refs/heads/<source>`'s message: `Merge branch 'refs/heads/<source>'`, with ` into
/// <branch>` unless the branch is `main` or `master` (the default of `merge.suppressDest`); a detached HEAD is `HEAD`.
pub fn merge_message(source: &str, current_branch: Option<&str>) -> String {
    let source = if source.starts_with("refs/") { source.to_string() } else { format!("refs/heads/{source}") };
    match current_branch {
        Some("main") | Some("master") => format!("Merge branch '{source}'\n"),
        Some(branch) => format!("Merge branch '{source}' into {branch}\n"),
        None => format!("Merge branch '{source}' into HEAD\n"),
    }
}

/// The hint Git appends to the message of a stopped merge or pick: a blank line, `Conflicts:` and each path, all
/// commented out.
pub fn conflicts_hint(message: &str, paths: &[String], comment: u8) -> String {
    let c = comment as char;
    let mut out = message.to_string();
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&format!("{c} Conflicts:\n"));
    for path in paths {
        out.push_str(&format!("{c}\t{path}\n"));
    }
    out
}

// ------------------------------------------------------------------------------------------------------ -x line

fn next_line_start(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |n| at + n + 1)
}

fn find_separator(line: &str) -> Option<usize> {
    let mut whitespace = false;
    for (at, c) in line.char_indices() {
        if c == ':' {
            return Some(at);
        }
        if !whitespace && (c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        if at != 0 && (c == ' ' || c == '\t') {
            whitespace = true;
            continue;
        }
        break;
    }
    None
}

/// Whether the message ends in a block of trailers (`has_conforming_footer`, a port of `find_trailer_block_start`).
pub fn has_trailer_block(message: &str, comment: u8) -> bool {
    let comment = comment as char;
    let buf = message;
    // the first paragraph is the title
    let mut end_of_title = buf.len();
    let mut at = 0;
    while at < buf.len() {
        let line = &buf[at..next_line_start(buf, at)];
        if !line.starts_with(comment) && line.trim().is_empty() {
            end_of_title = at;
            break;
        }
        at = next_line_start(buf, at);
    }
    if end_of_title == buf.len() {
        return false;
    }
    // the lines, last first
    let starts: Vec<usize> = {
        let mut v = Vec::new();
        let mut at = 0;
        while at < buf.len() {
            v.push(at);
            at = next_line_start(buf, at);
        }
        v
    };
    let mut only_spaces = true;
    let (mut recognized, mut trailer_lines, mut non_trailer_lines, mut continuation) = (false, 0usize, 0usize, 0usize);
    for &start in starts.iter().rev() {
        if start < end_of_title {
            break;
        }
        let line = &buf[start..next_line_start(buf, start)];
        if line.starts_with(comment) {
            non_trailer_lines += continuation;
            continuation = 0;
            continue;
        }
        if line.trim().is_empty() {
            if only_spaces {
                continue;
            }
            non_trailer_lines += continuation;
            if recognized && trailer_lines * 3 >= non_trailer_lines {
                return true;
            }
            return trailer_lines > 0 && non_trailer_lines == 0;
        }
        only_spaces = false;
        if line.starts_with("Signed-off-by: ") || line.starts_with("(cherry picked from commit ") {
            trailer_lines += 1;
            continuation = 0;
            recognized = true;
            continue;
        }
        match find_separator(line) {
            Some(at) if at >= 1 && !line.starts_with(char::is_whitespace) => {
                trailer_lines += 1;
                continuation = 0;
            }
            _ if line.starts_with(char::is_whitespace) => continuation += 1,
            _ => {
                non_trailer_lines += 1 + continuation;
                continuation = 0;
            }
        }
    }
    false
}

/// The message of a cherry-pick with `-x`: the picked commit's message, a blank line unless it already ends in
/// trailers, and `(cherry picked from commit <id>)`.
pub fn cherry_pick_message(original: &str, id: &str, record_origin: bool, comment: u8) -> String {
    let mut text = original.to_string();
    if record_origin {
        // Git keeps one line break at the end of the picked message, however many it had
        let kept = text.trim_end_matches('\n').len();
        // an empty line at the end of the message ends the trailer block, as Git reads it (the lines after it are
        // cleaned away later, but the origin line then follows an empty line)
        let blank_at_end = text.len() - kept > 1;
        text.truncate(kept);
        text.push('\n');
        let conforming = !blank_at_end && has_trailer_block(&text, comment);
        if !conforming {
            text.push('\n');
        }
        text.push_str(&format!("(cherry picked from commit {id})\n"));
    }
    // the commit that is made cleans the message up as `git stripspace` does: no trailing white space on a line, no
    // run of empty lines, none at the start or the end
    whitespace_cleanup(&text)
}

/// `git stripspace` without removing comments (`--cleanup=whitespace`).
pub fn whitespace_cleanup(message: &str) -> String {
    let mut out = String::new();
    let mut blank_run = false;
    for line in message.split('\n') {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run = !out.is_empty();
            continue;
        }
        if blank_run {
            out.push('\n');
            blank_run = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

// ------------------------------------------------------------------------------------------------------- markers

/// How conflicts are written into a file: `merge` (two sides) or `diff3`/`zdiff3` (with the base).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Merge,
    Diff3,
    Zdiff3,
}

/// `merge.conflictStyle`, which `refuse_unreproduced_settings` has checked.
pub fn conflict_style(repo: &Repository) -> Style {
    match repo.config().ok().and_then(|c| setting(&c, "merge.conflictstyle")).as_deref() {
        Some("diff3") => Style::Diff3,
        Some("zdiff3") => Style::Zdiff3,
        _ => Style::Merge,
    }
}

/// The names written after the markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labels {
    pub ours: String,
    pub theirs: String,
    pub base: String,
}

impl Labels {
    /// `git merge`: `HEAD` and the name as given on the command line. The base shows only in the diff3 styles, as the
    /// merge base's abbreviated id (`merged common ancestors` when the bases were merged first).
    pub fn for_merge(source: &str, base: Option<Oid>, several_bases: bool, short: usize) -> Labels {
        let base = if several_bases {
            "merged common ancestors".to_string()
        } else {
            base.map(|b| b.to_string()[..short].to_string()).unwrap_or_default()
        };
        Labels { ours: "HEAD".into(), theirs: source.to_string(), base }
    }

    /// `git cherry-pick`: `HEAD`, and `<abbreviated id> (<subject>)` for the picked commit and for its parent.
    pub fn for_pick(picked: &git2::Commit<'_>, short: usize) -> Labels {
        let theirs = format!("{} ({})", &picked.id().to_string()[..short], picked_subject(picked));
        let base = if picked.parent_count() == 0 { "empty tree".to_string() } else { format!("parent of {theirs}") };
        Labels { ours: "HEAD".into(), theirs, base }
    }
}

/// The subject of a picked commit, from the character set the commit names (as `picked_message` reads it).
pub(super) fn picked_subject(commit: &git2::Commit<'_>) -> String {
    use crate::native::{Charset, charset_of, decode_text, git_subject};
    match charset_of(commit) {
        Some(Charset::Utf8) | None => commit.summary().ok().flatten().unwrap_or("").to_string(),
        Some(other) => decode_text(other, commit.message_bytes()).map(|text| git_subject(&text)).unwrap_or_default(),
    }
}

/// The text of one conflicted file: the three versions merged with markers. `None` when libgit2 cannot say (a binary
/// file, a missing side): the caller keeps the side Git keeps. `algorithm` is the one of the merge that found the conflict.
pub fn render_conflict(
    repo: &Repository,
    ancestor: Option<&git2::IndexEntry>,
    ours: Option<&git2::IndexEntry>,
    theirs: Option<&git2::IndexEntry>,
    labels: &Labels,
    style: Style,
    algorithm: Algorithm,
) -> Result<Option<Vec<u8>>> {
    let (Some(ours), Some(theirs)) = (ours, theirs) else { return Ok(None) };
    let read = |entry: &git2::IndexEntry| repo.find_blob(entry.id).map_err(|e| super::fatal(&e));
    let base = ancestor.map(read).transpose()?;
    let (ours_blob, theirs_blob) = (read(ours)?, read(theirs)?);
    let texts = [base.as_ref().map_or(&b""[..], |blob| blob.content()), ours_blob.content(), theirs_blob.content()];
    render_texts(texts, labels, style, false, algorithm).map(Some)
}

/// The text of a conflicted file from its versions (the base, empty when there is none, our side and their side), merged
/// with markers, or (`union`) with both sides' lines where they conflict.
pub(super) fn render_texts(
    texts: [&[u8]; 3],
    labels: &Labels,
    style: Style,
    union: bool,
    algorithm: Algorithm,
) -> Result<Vec<u8>> {
    let mut options = algorithm.file_options();
    if union {
        options.favor(git2::FileFavor::Union);
    }
    let label = |e: git2::Error| super::fatal(&e);
    options.ancestor_label(&labels.base).map_err(label)?;
    options.our_label(&labels.ours).map_err(label)?;
    options.their_label(&labels.theirs).map_err(label)?;
    match style {
        Style::Merge => {}
        Style::Diff3 => {
            options.style_diff3(true);
        }
        Style::Zdiff3 => {
            options.style_zdiff3(true);
        }
    }
    let result = merge_texts(texts, [0o100644; 3], &mut options).map_err(|e| super::fatal(&e))?;
    Ok(result.content().to_vec())
}

/// libgit2's merge of three texts, of files with these modes (base, our side, their side).
pub(super) fn merge_texts(
    texts: [&[u8]; 3],
    modes: [u32; 3],
    options: &mut git2::MergeFileOptions,
) -> std::result::Result<git2::MergeFileResult, git2::Error> {
    let [base, ours, theirs] = [0, 1, 2].map(|at| {
        let mode = if modes[at] == 0o100755 { git2::FileMode::BlobExecutable } else { git2::FileMode::Blob };
        let mut input = git2::MergeFileInput::new();
        input.content(texts[at]).mode(Some(mode));
        input
    });
    git2::merge_file(&base, &ours, &theirs, Some(options))
}

// ------------------------------------------------------------------------------------------------- state files

pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let lock = path.with_extension("lock");
    let io = |e: std::io::Error| git_error(format!("fatal: cannot write {}: {e}", path.display()), 128);
    {
        let mut file = super::lock_file::create_exclusive(&lock).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                super::lock_error("merge", format!("{}.lock", path.file_name().unwrap_or_default().to_string_lossy()))
            } else {
                io(e)
            }
        })?;
        std::io::Write::write_all(&mut file, bytes).and_then(|()| file.sync_all()).map_err(io)?;
    }
    super::index_txn::rename_with_retry(&lock, path, std::time::Duration::from_millis(300)).map_err(|e| {
        let _ = std::fs::remove_file(&lock);
        super::fatal(&e)
    })
}

/// What a merge that stops on conflicts leaves in the Git folder.
pub struct MergeStop {
    pub head: Oid,
    pub merge_heads: Vec<Oid>,
    pub message: String,
    /// The tree of the working folder as it was left (conflict markers included): the `AUTO_MERGE` pseudo reference.
    pub auto_merge: Option<Oid>,
}

/// `ORIG_HEAD`, `MERGE_HEAD`, `MERGE_MODE` (empty: neither `--no-ff` nor `--ff-only`), `MERGE_MSG` and `AUTO_MERGE`.
pub fn write_merge_stop(repo: &Repository, stop: &MergeStop) -> Result<()> {
    let git = repo.path();
    // `MERGE_HEAD` first: a stop after it is a merge in progress, whose commit joins both branches
    let heads: String = stop.merge_heads.iter().map(|id| format!("{id}\n")).collect();
    write_file(&git.join("MERGE_HEAD"), heads.as_bytes())?;
    write_file(&git.join("MERGE_MODE"), b"")?;
    write_file(&git.join("MERGE_MSG"), stop.message.as_bytes())?;
    set_pseudo(git, Pseudo::OrigHead, stop.head)?;
    if let Some(tree) = stop.auto_merge {
        set_pseudo(git, Pseudo::AutoMerge, tree)?;
    }
    Ok(())
}

/// What a cherry-pick that stops on conflicts leaves: `CHERRY_PICK_HEAD`, `MERGE_MSG` and `AUTO_MERGE`.
pub fn write_pick_stop(repo: &Repository, picked: Oid, message: &str, auto_merge: Option<Oid>) -> Result<()> {
    let git = repo.path();
    set_pseudo(git, Pseudo::CherryPickHead, picked)?;
    write_file(&git.join("MERGE_MSG"), message.as_bytes())?;
    if let Some(tree) = auto_merge {
        set_pseudo(git, Pseudo::AutoMerge, tree)?;
    }
    Ok(())
}
