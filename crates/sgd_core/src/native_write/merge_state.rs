//! The texts and state files of a merge and of a cherry-pick, as Git leaves them, without a Git program and without
//! touching the working folder or the index: the merge message, the `# Conflicts:` hint, the `-x` line of a
//! cherry-pick, the conflict labels and the conflict markers, and the files `MERGE_HEAD`, `MERGE_MSG`, `MERGE_MODE`,
//! `ORIG_HEAD`, `CHERRY_PICK_HEAD` and `AUTO_MERGE`.
//!
//! These texts are what `git merge --ff --no-edit -- <name>` and `git cherry-pick [-x]` leave, `<name>` being the
//! branch as `name_of_branch` calls it: the merge message, the reflog and the conflict marker name it so. The tests
//! compare each text with the real command's.
//!
//! The `refuse_*_settings` name every setting that would change one of these texts or make Git do more than is reproduced
//! (`merge.suppressDest`, branch descriptions, ...), each where Git comes to it.

use super::flush::{self, Own};
use super::guards;
use super::merge_compute::Algorithm;
use crate::config_value::{self, Choose as _};
use crate::process::{git_error, unsupported_error};
use crate::ref_store::{Pseudo, set_pseudo};
use crate::trailer_block::ends_in_trailers;
use anyhow::Result;
use git2::{Oid, Repository};
use std::io::ErrorKind;
use std::path::Path;

/// Whether `key` is on. For the settings that Git reads line by line: it stops at one it can't read, also where a later line
/// counts.
fn is_on(config: &git2::Config, key: &str, operation: &str) -> Result<bool> {
    let mut on = false;
    for line in config_value::all(config, key).unsupported(operation)? {
        on = line.flag().unsupported(operation)?;
    }
    Ok(on)
}

/// Refuses, by name and before anything is written, a setting that changes what `git cherry-pick` writes and is not
/// reproduced here. (The `merge.*` settings of messages and `merge.autostash` are for `git merge` alone. What matters at a
/// conflict is asked for there: [`conflict_settings`].)
pub fn refuse_pick_settings(repo: &Repository, operation: &str) -> Result<()> {
    let config = config_value::as_they_are(repo)?;
    guards::refuse_valueless(&config, operation, &["core.commentchar"])?;
    refuse_conflict_style(&config, operation)?;
    if guards::comment_char(&config).is_none() {
        return Err(refused(operation, "core.commentChar is not a single character".into()));
    }
    Ok(())
}

fn refused(operation: &str, what: String) -> anyhow::Error {
    unsupported_error(operation.to_string(), format!("{what}; nothing was changed"))
}

/// Refuses, by name and before anything is written, every setting that changes what `git merge` writes and is not reproduced
/// here: this part Git reads before it knows what the merge will be. A fast-forward makes no message and has no conflict, so
/// the other two are asked for where Git comes to them.
pub fn refuse_settings_of_every_merge(repo: &Repository, operation: &str, current_branch: Option<&str>) -> Result<()> {
    let config = config_value::as_they_are(repo)?;
    guards::refuse_valueless(&config, operation, &["core.commentchar"])?;
    refuse_conflict_style(&config, operation)?;
    if is_on(&config, "merge.verifysignatures", operation)? {
        return Err(refused(operation, "merge.verifysignatures is on".to_string()));
    }
    if let Some(branch) = current_branch
        && config_value::setting(&config, &format!("branch.{branch}.mergeOptions")).unsupported(operation)?.is_some()
    {
        return Err(refused(operation, format!("branch.{branch}.mergeOptions is set")));
    }
    Ok(())
}

fn refuse_conflict_style(config: &git2::Config, operation: &str) -> Result<()> {
    for line in config_value::all(config, "merge.conflictstyle").unsupported(operation)? {
        let style = line.text().unsupported(operation)?;
        if !matches!(style, "merge" | "diff3" | "zdiff3") {
            return Err(refused(operation, format!("merge.conflictStyle is '{style}'")));
        }
    }
    Ok(())
}

/// The part for a merge that makes a commit: what is in its message, and its signature.
pub fn refuse_message_settings(repo: &Repository, operation: &str) -> Result<()> {
    let config = config_value::as_they_are(repo)?;
    guards::refuse_valueless(&config, operation, &["merge.suppressdest"])?;
    if config_value::setting(&config, "merge.suppressDest").unsupported(operation)?.is_some() {
        return Err(refused(operation, "merge.suppressDest is set".into()));
    }
    if is_on(&config, "merge.branchdesc", operation)? {
        let why = "merge.branchDesc is on, which adds branch descriptions to the merge message";
        return Err(refused(operation, why.into()));
    }
    if let Some((_, reason)) = guards::unsupported_commit_setting(&config)
        && reason.contains("gpgSign")
    {
        return Err(refused(operation, reason));
    }
    if guards::comment_char(&config).is_none() {
        return Err(refused(operation, "core.commentChar is not a single character".into()));
    }
    Ok(())
}

/// The part for a merge that conflicts, a stash apply's too: how a conflict is laid out, and `rerere`, for which Git looks
/// only then.
pub fn conflict_settings(repo: &Repository, operation: &str) -> Result<Rerere> {
    let config = config_value::as_they_are(repo)?;
    refuse_conflict_style(&config, operation)?;
    // (nothing is recorded, so it changes nothing here; Git stops when it can't read it)
    config_value::flag(&config, "rerere.autoupdate").unsupported(operation)?;
    // on when asked for, or when its folder is there and nothing says otherwise
    let enabled = config_value::flag(&config, "rerere.enabled").unsupported(operation)?;
    let is_on = enabled.unwrap_or_else(|| repo.commondir().join("rr-cache").is_dir());
    if is_on {
        super::state_files_free(repo.path(), operation, &[OPEN_CONFLICTS])?;
    }
    Ok(Rerere { is_on })
}

/// The file in which Git notes the open conflicts whose resolutions its next commit records: `<id>\t<path>\0` for each.
const OPEN_CONFLICTS: &str = "MERGE_RR";

/// Git's recorded resolutions, where a conflict is written. The engine neither uses nor records any (known difference in
/// ARCHITECTURE.md), and `rr-cache` stays as it is.
#[derive(Clone, Copy)]
pub struct Rerere {
    is_on: bool,
}

impl Rerere {
    /// The conflicts in `paths` are written: what there is to say about it.
    ///
    /// The note of an earlier conflict in one of these files goes: one stays when what a stash changed is put back. Git writes
    /// its new conflict in that place. With the old one there, Git's next commit would record the resolution of the new
    /// conflict for the old one, and use it for that later (test `the_note_of_an_earlier_conflict_in_the_file_goes`).
    pub fn is_left_out(self, repo: &Repository, paths: &[String]) -> Vec<String> {
        if !self.is_on {
            return Vec::new();
        }
        let mut said = vec![NOT_USED.to_string()];
        if let Err(error) = forget_open_conflicts(repo, paths) {
            said.push(format!(
                "Git still has a note of an earlier conflict in one of these files ({}). Run `git rerere clear` in a \
                 terminal before you commit there: Git would record this resolution for the earlier conflict.",
                super::why(&error)
            ));
        }
        said
    }
}

fn forget_open_conflicts(repo: &Repository, paths: &[String]) -> Result<()> {
    let noted = match std::fs::read(repo.path().join(OPEN_CONFLICTS)) {
        Ok(noted) => noted,
        // (with a folder there Git cannot record anything either)
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::IsADirectory) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let is_other = |note: &&[u8]| {
        let path = note.splitn(2, |byte| *byte == b'\t').nth(1).unwrap_or_default();
        !paths.iter().any(|conflict| path.strip_suffix(b"\0") == Some(conflict.as_bytes()))
    };
    let others = noted.split_inclusive(|byte| *byte == 0).filter(is_other).collect::<Vec<_>>().concat();
    if others == noted { Ok(()) } else { super::integrate::write_state_file(repo.path(), OPEN_CONFLICTS, &others) }
}

/// What a conflict says where Git would look at its recorded resolutions.
const NOT_USED: &str = "Git would have looked for recorded resolutions of these conflicts (rerere). Simple Git Desktop does \
                        not use them, and does not record how you resolve these conflicts.";

/// The comment character of the repository's messages.
pub fn comment_character(repo: &Repository) -> u8 {
    repo.config().ok().and_then(|c| guards::comment_char(&c)).unwrap_or(b'#')
}

/// What the branch `source` is called in the merge's message, reflog and conflict markers: what a person would type,
/// `git merge <source>`, where Git takes that for this branch, else `refs/heads/<source>`. Git looks a name up as a
/// reference under `refs/`, as a tag, as a branch, then as a remote-tracking branch, and a whole object id or a file
/// such as `ORIG_HEAD` comes before all of them; wherever something else has the name too, the long one is used.
pub fn name_of_branch(repo: &Repository, source: &str) -> String {
    let others = [
        format!("refs/{source}"),
        format!("refs/tags/{source}"),
        format!("refs/remotes/{source}"),
        format!("refs/remotes/{source}/HEAD"),
    ];
    let pseudo = source.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') && repo.path().join(source).is_file();
    let object = matches!(source.len(), 40 | 64) && source.bytes().all(|b| b.is_ascii_hexdigit());
    let taken = others.iter().any(|name| repo.find_reference(name).is_ok())
        || (source.starts_with("refs/") && repo.find_reference(source).is_ok());
    match taken || pseudo || object || source == "@" {
        true => format!("refs/heads/{source}"),
        false => source.to_string(),
    }
}

/// What the reference `reference` (a remote-tracking branch, or what a fetch rule stores elsewhere) is called in the
/// merge's message, reflog and conflict markers: the short name that Git takes for it, else the full one.
pub fn name_of_tracked(repo: &Repository, reference: &str) -> String {
    let Some(short) = reference.strip_prefix("refs/remotes/") else {
        // (Git looks `refs/<short>` up before anything else under `refs/`)
        return reference.strip_prefix("refs/").unwrap_or(reference).to_string();
    };
    let others = [format!("refs/{short}"), format!("refs/tags/{short}"), format!("refs/heads/{short}")];
    match others.iter().any(|name| repo.find_reference(name).is_ok()) {
        true => reference.to_string(),
        false => short.to_string(),
    }
}

/// What the message calls the thing that was merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    Branch,
    RemoteTracking,
    /// A reference that is neither: `Merge commit '<name>'`.
    Commit,
}

impl Merged {
    pub fn of_reference(reference: &str) -> Self {
        if reference.starts_with("refs/heads/") {
            Merged::Branch
        } else if reference.starts_with("refs/remotes/") {
            Merged::RemoteTracking
        } else {
            Merged::Commit
        }
    }

    fn words(self) -> &'static str {
        match self {
            Merged::Branch => "branch",
            Merged::RemoteTracking => "remote-tracking branch",
            Merged::Commit => "commit",
        }
    }
}

/// `git merge --ff --no-edit -- <name>`'s message: `Merge branch '<name>'` ([`name_of_branch`]), with ` into <branch>`
/// unless the branch is `main` or `master` (the default of `merge.suppressDest`); a detached HEAD is `HEAD`.
pub fn merge_message(source: &str, current_branch: Option<&str>) -> String {
    merge_title(Merged::Branch, source, current_branch)
}

/// [`merge_message`] of any kind of source.
pub fn merge_title(kind: Merged, source: &str, current_branch: Option<&str>) -> String {
    let kind = kind.words();
    match current_branch {
        Some("main") | Some("master") => format!("Merge {kind} '{source}'\n"),
        Some(branch) => format!("Merge {kind} '{source}' into {branch}\n"),
        None => format!("Merge {kind} '{source}' into HEAD\n"),
    }
}

/// How many commits `merge.log`, or its older name `merge.summary`, puts into the message of a merge
/// (git-fmt-merge-msg(1)): the last one that is set counts, `true` means 20.
pub fn merged_commits_listed(repo: &Repository, operation: &str) -> Result<usize> {
    let config = config_value::as_they_are(repo)?;
    let mut listed = 0;
    for setting in config_value::any_of(&config, &["merge.log", "merge.summary"]).unsupported(operation)? {
        let value = if setting.value.is_none() { "true" } else { setting.text().unsupported(operation)? };
        listed = match value.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" => 20,
            "false" | "no" | "off" | "" => 0,
            _ => match git2::Config::parse_i32(value).ok().and_then(|number| usize::try_from(number).ok()) {
                Some(number) => number,
                None => {
                    let why = format!("{} is {value}, which is not a number of commits", setting.name);
                    return Err(refused(operation, why));
                }
            },
        };
    }
    Ok(listed)
}

/// The list `merge.log` adds below the title: the subjects of the commits the merge brings,
/// newest first and without the merges among them, `limit` of them at most.
pub fn merged_commits(
    repo: &Repository,
    operation: &str,
    (kind, source): (Merged, &str),
    [head, theirs]: [Oid; 2],
    limit: usize,
) -> Result<String> {
    if limit == 0 {
        return Ok(String::new());
    }
    let mut walk = repo.revwalk()?;
    // (no sorting: with commits hidden the walk is Git's, newest first and, for one date, in the order they were found)
    walk.push(theirs)?;
    walk.hide(head)?;
    let (mut lines, mut count) = (String::new(), 0);
    for id in walk {
        let commit = repo.find_commit(id?)?;
        if commit.parent_count() > 1 {
            continue;
        }
        count += 1;
        if count <= limit {
            let text = super::commit::picked_message(&commit, operation)?;
            let subject = crate::native::git_subject(&text).trim_start().to_string();
            let subject = if subject.is_empty() { commit.id().to_string() } else { subject };
            lines.push_str(&format!("  {subject}\n"));
        }
    }
    let more = count > limit;
    let number = if more { format!(" ({count} commits)") } else { String::new() };
    let title = match kind {
        Merged::Commit => format!("commit '{source}'"),
        _ => source.to_string(),
    };
    Ok(format!("\n* {title}:{number}\n{lines}{}", if more { "  ...\n" } else { "" }))
}

/// The hint below the message of a stopped merge or pick: an empty line, `Conflicts:` and each path, all commented out. With
/// `scissors` (`commit.cleanup`) the line that a commit cuts at stands above it. The line end that `message` lacks is not
/// made up for: the hint's empty line gives it (test `a_pick_that_stops_and_is_continued_records_gits_message`).
pub fn conflicts_hint(message: &str, paths: &[String], comment: u8, scissors: bool) -> String {
    let c = comment as char;
    let mut out = format!("{message}\n");
    if scissors {
        out.push_str(&format!(
            "{c} ------------------------ >8 ------------------------\n{c} Do not modify or remove the line above.\n\
             {c} Everything below it will be ignored.\n{c}\n"
        ));
    }
    out.push_str(&format!("{c} Conflicts:\n"));
    for path in paths {
        out.push_str(&format!("{c}\t{path}\n"));
    }
    out
}

// ------------------------------------------------------------------------------------------------------ -x line

/// The message a cherry-pick starts from: the picked commit's as it is, from its first line that is not empty. With
/// `record_origin` (`-x`) `(cherry picked from commit <id>)` is added, after an empty line unless the message ends in
/// trailers (empty lines below them do not matter). It is cleaned only when it is committed (tests/native_pick_message.rs).
pub fn cherry_pick_message(original: &str, id: &str, record_origin: bool, comment: u8) -> String {
    let is_empty = |line: &str| line.trim_matches([' ', '\t', '\r', '\n']).is_empty();
    let mut text: String = original.split_inclusive('\n').skip_while(|line| is_empty(line)).collect();
    if record_origin {
        text = super::commit::complete_line(&text);
        if !ends_in_trailers(&text, comment) {
            text.push('\n');
        }
        text.push_str(&format!("(cherry picked from commit {id})\n"));
    }
    text
}

// ------------------------------------------------------------------------------------------------------- markers

/// How conflicts are written into a file: `merge` (two sides) or `diff3`/`zdiff3` (with the base).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Merge,
    Diff3,
    Zdiff3,
}

/// `merge.conflictStyle`, which `conflict_settings` has checked.
pub fn conflict_style(repo: &Repository) -> Style {
    let style =
        config_value::as_they_are(repo).ok().and_then(|c| config_value::text(&c, "merge.conflictstyle").ok()?);
    match style.as_deref() {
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
    /// By how much the markers are longer than Git's usual seven.
    pub longer: u16,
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
        Labels { ours: "HEAD".into(), theirs: source.to_string(), base, longer: 0 }
    }

    /// The labels for the merge of two merge bases, `depth` levels below the merge the person asked for: the markers
    /// are two longer for each level, so that they can be told from those of the merge above (test
    /// `bases_whose_text_conflicts_go_on_with_gits_markers`).
    pub fn for_bases(depth: u16, base: Option<Oid>, several_bases: bool, short: usize) -> Labels {
        Labels {
            ours: "Temporary merge branch 1".into(),
            longer: 2 * depth,
            ..Labels::for_merge("Temporary merge branch 2", base, several_bases, short)
        }
    }

    /// The labels of a stash that conflicts, as `git stash apply` writes them into the markers (test
    /// `a_stash_that_conflicts_is_laid_out_as_the_command_route_does`). `unmoved`: the index is what the stash was made
    /// on.
    pub fn for_stash(unmoved: bool) -> Labels {
        let ours = if unmoved { "Version stash was based on" } else { "Updated upstream" };
        Labels { ours: ours.into(), theirs: "Stashed changes".into(), base: "Stash base".into(), longer: 0 }
    }

    /// The labels of a file that one side moved: each version's label carries the name the file has in it.
    pub fn with_names(&self, moved: &super::merge_compute::Moved) -> Labels {
        let [from, to] = [&moved.from, &moved.to].map(|name| String::from_utf8_lossy(name));
        let (ours, theirs) = if moved.by_ours { (&to, &from) } else { (&from, &to) };
        Labels {
            ours: format!("{}:{ours}", self.ours),
            theirs: format!("{}:{theirs}", self.theirs),
            base: format!("{}:{from}", self.base),
            longer: self.longer,
        }
    }

    /// `git cherry-pick`: `HEAD`, and `<abbreviated id> (<subject>)` for the picked commit and for its parent.
    pub fn for_pick(picked: &git2::Commit<'_>, short: usize) -> Labels {
        let theirs = format!("{} ({})", &picked.id().to_string()[..short], picked_subject(picked));
        let base = if picked.parent_count() == 0 { "empty tree".to_string() } else { format!("parent of {theirs}") };
        Labels { ours: "HEAD".into(), theirs, base, longer: 0 }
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
    let mut options = options_of(labels, style, algorithm)?;
    if union {
        options.favor(git2::FileFavor::Union);
    }
    let result = merge_texts(texts, [0o100644; 3], &mut options).map_err(|e| super::fatal(&e))?;
    Ok(result.content().to_vec())
}

/// How conflicts are written: the names at the markers, their length and the style.
pub(super) fn options_of(labels: &Labels, style: Style, algorithm: Algorithm) -> Result<git2::MergeFileOptions> {
    let mut options = algorithm.file_options();
    let label = |e: git2::Error| super::fatal(&e);
    options.ancestor_label(&labels.base).map_err(label)?;
    options.our_label(&labels.ours).map_err(label)?;
    options.their_label(&labels.theirs).map_err(label)?;
    options.marker_size(7 + labels.longer);
    match style {
        Style::Merge => {}
        Style::Diff3 => {
            options.style_diff3(true);
        }
        Style::Zdiff3 => {
            options.style_zdiff3(true);
        }
    }
    Ok(options)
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

/// Writes a state file. `flushed`: which one it is, when it may have to be flushed.
pub(crate) fn write_file(path: &Path, bytes: &[u8], flushed: Option<Own>) -> Result<()> {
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
        std::io::Write::write_all(&mut file, bytes)
            .and_then(|()| flushed.map_or(Ok(()), |what| flush::file(&file, what)))
            .and_then(|()| crate::written::close(file, path))
            .map_err(|error| {
                // (a lock that stays would stop every later write, Git's too)
                let _ = std::fs::remove_file(&lock);
                io(error)
            })?;
    }
    super::index_txn::rename_with_retry(&lock, path, std::time::Duration::from_millis(300)).map_err(|e| {
        let _ = std::fs::remove_file(&lock);
        git_error(format!("fatal: cannot write {}: {}", path.display(), e.message()), 128)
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

/// `ORIG_HEAD`, `MERGE_HEAD`, `MERGE_MODE` (empty: neither `--no-ff` nor `--ff-only`), `MERGE_MSG` and `AUTO_MERGE`. The
/// `MERGE_*` are not flushed here: `interrupted_merge` does it once, before it takes the note of the merge away.
pub fn write_merge_stop(repo: &Repository, stop: &MergeStop) -> Result<()> {
    let git = repo.path();
    // `MERGE_HEAD` first: a stop after it is a merge in progress, whose commit joins both branches
    let heads: String = stop.merge_heads.iter().map(|id| format!("{id}\n")).collect();
    let step = |name: &str| super::failpoint(name).map_err(|e| git_error(format!("fatal: {e}"), 128));
    // (Git does not share these three in a shared repository)
    let write = |name: &str, bytes: &[u8]| super::sharing::as_umask(|| write_file(&git.join(name), bytes, None));
    write("MERGE_HEAD", heads.as_bytes())?;
    step("merge:head")?;
    write("MERGE_MODE", b"")?;
    step("merge:mode")?;
    write("MERGE_MSG", stop.message.as_bytes())?;
    step("merge:recorded")?;
    set_pseudo(git, Pseudo::OrigHead, stop.head)?;
    if let Some(tree) = stop.auto_merge {
        set_pseudo(git, Pseudo::AutoMerge, tree)?;
    }
    Ok(())
}

/// What a cherry-pick that stops on conflicts leaves: `CHERRY_PICK_HEAD` (none when it commits nothing), `MERGE_MSG` and
/// `AUTO_MERGE`.
pub fn write_pick_stop(repo: &Repository, picked: Option<Oid>, message: &str, auto_merge: Option<Oid>) -> Result<()> {
    let git = repo.path();
    if let Some(picked) = picked {
        set_pseudo(git, Pseudo::CherryPickHead, picked)?;
    }
    write_file(&git.join("MERGE_MSG"), message.as_bytes(), None)?;
    if let Some(tree) = auto_merge {
        set_pseudo(git, Pseudo::AutoMerge, tree)?;
    }
    Ok(())
}
