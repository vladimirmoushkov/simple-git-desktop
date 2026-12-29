//! Staging and unstaging single lines of one file's changes, as `git add -p` and `git reset -p` do. New in the Rust
//! edition: the C# app stages whole files only.
//!
//! The comparison names the picked lines by their line numbers (a removed line by its old number, an added line by its
//! new one) and the text it showed for them. The write reads the file's patch again from Git as bytes, so CRLF line
//! ends, tabs, a missing final newline and any encoding pass through untouched; checks that every picked line is still
//! there with the same text (the file may have changed since it was shown); cuts the patch down to the picked lines;
//! and applies it to the index with `git apply --cached` (`--reverse` to unstage). With the Git program that is the only
//! writer of the index; the built-in engine does the same cut and applies it itself
//! ([`crate::native_write::staging`]).
//!
//! Cutting the patch down, for staging (the unstaged comparison: index → working file):
//! - a picked `+` line stays and an unpicked one is dropped; a picked `-` line stays and an unpicked one becomes
//!   context, so the preimage is the index exactly as Git printed it;
//! - unstaging (the staged comparison: HEAD → index, applied in reverse) mirrors it: an unpicked `+` line becomes
//!   context and an unpicked `-` line is dropped, so the postimage is the index;
//! - the side Git applies to keeps each hunk's start and count; the other side's count is what is left and its start
//!   moves by what the earlier hunks gained or lost. A hunk left without changes is dropped;
//! - "\ No newline at end of file" stays with its line, unless the file then has other lines after it, in both
//!   directions: the two would become one line. A line that stays is then replaced by itself with a newline (as removed
//!   and added again), and one that comes in has its newline;
//! - mode changes are left out: the index keeps its mode, as `git add -p` does when its mode question is answered no;
//! - an untracked file must still be untracked and unignored. Its patch comes from `git diff --no-index` against
//!   /dev/null. Only the final creation patch touches the index, so a failed pick cannot unstage a terminal's work;
//! - a new file stays a creation (its preimage is empty either way) unless unstaging only some of its lines, which
//!   edits the staged file; a deleted file stays a deletion when all of it is staged, or when unstaging (the index has
//!   no such file, so the picked lines recreate it); otherwise the patch edits the file in place. A staged rename is
//!   edited under its new name, so the rename stays staged.
//!
//! Binary files, submodules, symbolic links, conflicts and files Git filters (`filter`, LFS) or converts for
//! comparison (`textconv`) are refused; the workspace disables line staging for them first and says why.

use std::collections::HashMap;

use anyhow::Result;

use crate::Git;
use crate::cancel::Cancel;
use crate::model::{DiffKind, DiffRequest, RepositoryLocation};
use crate::parse::hunk_header;
use crate::process::{RunOptions, git_error};
use crate::repository::require_worktree;
use crate::write_guard::WriteKind;

/// A line the user picked: its number on its side of the comparison and the text the comparison showed for it (the
/// patch line without its marker and final CR, tabs expanded to 4-column stops: `sgd_model::Row::text`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedLine {
    pub number: u32,
    pub text: String,
}

/// The lines of one file's comparison to stage (or unstage).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinePick {
    /// Removed lines (`-`), by their old line number.
    pub removed: Vec<PickedLine>,
    /// Added lines (`+`), by their new line number.
    pub added: Vec<PickedLine>,
}

impl LinePick {
    pub fn len(&self) -> usize {
        self.removed.len() + self.added.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The tab stops of the comparison's text (`sgd_model::TAB_SIZE`).
const TAB_SIZE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Context,
    Removed,
    Added,
}

/// One line of a hunk: its text after the marker (with the patch's own line feed), the "\ No newline at end of
/// file" line that follows it, and its numbers.
pub(crate) struct Line<'a> {
    pub(crate) kind: Kind,
    pub(crate) body: &'a [u8],
    pub(crate) no_newline: Option<&'a [u8]>,
    pub(crate) old: u32,
    pub(crate) new: u32,
}

pub(crate) struct Hunk<'a> {
    pub(crate) old_start: u32,
    pub(crate) old_count: u32,
    pub(crate) new_start: u32,
    pub(crate) new_count: u32,
    /// What follows the second "@@" (the function context), without the line feed.
    section: &'a [u8],
    pub(crate) lines: Vec<Line<'a>>,
}

/// One file's patch as Git printed it.
pub(crate) struct FilePatch<'a> {
    diff_line: &'a [u8],
    pub(crate) new_file_mode: Option<&'a [u8]>,
    pub(crate) deleted_file_mode: Option<&'a [u8]>,
    /// The names after "--- " and "+++ " (quoted as Git quotes them, with any trailing tab), None for /dev/null.
    old_name: Option<&'a [u8]>,
    new_name: Option<&'a [u8]>,
    pub(crate) binary: bool,
    pub(crate) submodule: bool,
    pub(crate) symlink: bool,
    pub(crate) hunks: Vec<Hunk<'a>>,
}

/// Lines with their line feeds (the last one may have none).
pub(crate) fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            lines.push(&bytes[start..=index]);
            start = index + 1;
        }
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

pub(crate) fn without_line_feed(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

fn name_after<'a>(line: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let name = without_line_feed(line.strip_prefix(prefix)?);
    (name != b"/dev/null").then_some(name)
}

fn mode_is(line: &[u8], mode: &[u8]) -> bool {
    without_line_feed(line).ends_with(mode)
}

/// `patch` with what the `rest` of the lines, a second part, says of its kind.
fn with_another_part<'a>(mut patch: FilePatch<'a>, rest: &[&[u8]]) -> Result<FilePatch<'a>> {
    rest.iter().for_each(|line| note_kind(&mut patch, line));
    if patch.submodule || patch.symlink {
        return Ok(patch);
    }
    Err(git_error("The comparison holds more than one file.", -1))
}

/// Whether `line` of a patch's header says that the file is a submodule, or a link.
fn note_kind(patch: &mut FilePatch<'_>, line: &[u8]) {
    let names_a_mode = [&b"index "[..], b"new file mode ", b"deleted file mode ", b"old mode ", b"new mode "]
        .iter()
        .any(|start| line.starts_with(start));
    patch.submodule |= names_a_mode && mode_is(line, b" 160000");
    patch.symlink |= names_a_mode && mode_is(line, b" 120000");
}

/// Parses the patch of one file. Errors when it is not a patch of exactly one file. A path that became another kind of thing
/// has two parts, a deletion and an addition: such a patch only says what it is, for nothing is cut out of it.
pub(crate) fn parse(bytes: &[u8]) -> Result<FilePatch<'_>> {
    let lines = split_lines(bytes);
    let Some(first) = lines.first().filter(|line| line.starts_with(b"diff --git ")) else {
        return Err(git_error("The file has no changes to stage.", -1));
    };
    let mut patch = FilePatch {
        diff_line: first,
        new_file_mode: None,
        deleted_file_mode: None,
        old_name: None,
        new_name: None,
        binary: false,
        submodule: false,
        symlink: false,
        hunks: Vec::new(),
    };
    let mut index = 1;
    while index < lines.len() && !lines[index].starts_with(b"@@ ") {
        let line = lines[index];
        if line.starts_with(b"diff --git ") {
            return with_another_part(patch, &lines[index..]);
        }
        if line.starts_with(b"new file mode ") {
            patch.new_file_mode = Some(line);
        } else if line.starts_with(b"deleted file mode ") {
            patch.deleted_file_mode = Some(line);
        } else if line.starts_with(b"--- ") {
            patch.old_name = name_after(line, b"--- ");
        } else if line.starts_with(b"+++ ") {
            patch.new_name = name_after(line, b"+++ ");
        } else if line.starts_with(b"Binary files ") || without_line_feed(line) == b"GIT binary patch" {
            patch.binary = true;
        }
        note_kind(&mut patch, line);
        index += 1;
    }
    while index < lines.len() {
        if lines[index].starts_with(b"diff --git ") {
            return with_another_part(patch, &lines[index..]);
        }
        let header = String::from_utf8_lossy(without_line_feed(lines[index]));
        let Some((old_start, old_count, new_start, new_count)) = hunk_header(&header) else {
            return Err(git_error("Git's patch could not be read.", -1));
        };
        let raw = without_line_feed(lines[index]);
        // "@@ -a,b +c,d @@ section": the section starts after the second "@@".
        let section = raw[2..].windows(2).position(|pair| pair == b"@@").map_or(&raw[raw.len()..], |at| &raw[at + 4..]);
        let mut hunk = Hunk {
            old_start,
            old_count: old_count.unwrap_or(1),
            new_start,
            new_count: new_count.unwrap_or(1),
            section,
            lines: Vec::new(),
        };
        index += 1;
        let (mut old, mut new) = (old_start, new_start);
        let (mut old_left, mut new_left) = (hunk.old_count, hunk.new_count);
        while (old_left > 0 || new_left > 0) && index < lines.len() {
            let line = lines[index];
            let (kind, body) = match line.first() {
                Some(b' ') => (Kind::Context, &line[1..]),
                Some(b'-') => (Kind::Removed, &line[1..]),
                Some(b'+') => (Kind::Added, &line[1..]),
                // An empty context line (some tools strip the space; Git does not).
                Some(b'\n') => (Kind::Context, line),
                Some(b'\\') => {
                    index += 1;
                    continue;
                }
                _ => return Err(git_error("Git's patch could not be read.", -1)),
            };
            hunk.lines.push(Line { kind, body, no_newline: None, old, new });
            match kind {
                Kind::Context => {
                    old += 1;
                    new += 1;
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
                Kind::Removed => {
                    old += 1;
                    old_left = old_left.saturating_sub(1);
                }
                Kind::Added => {
                    new += 1;
                    new_left = new_left.saturating_sub(1);
                }
            }
            index += 1;
            if let Some(marker) = lines.get(index).filter(|next| next.first() == Some(&b'\\')) {
                hunk.lines.last_mut().unwrap().no_newline = Some(marker);
                index += 1;
            }
        }
        patch.hunks.push(hunk);
    }
    Ok(patch)
}

/// The text the comparison shows for a patch line's body: decoded (invalid bytes replaced), without the line feed and
/// a final CR, tabs expanded to 4-column stops (C#: `DiffRow`'s text; `sgd_model`'s builder).
fn shown_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(without_line_feed(body));
    let text = text.strip_suffix('\r').unwrap_or(&text);
    if !text.contains('\t') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut column = 0;
    for c in text.chars() {
        if c == '\t' {
            let pad = TAB_SIZE - column % TAB_SIZE;
            out.extend(std::iter::repeat_n(' ', pad));
            column += pad;
        } else {
            out.push(c);
            column += 1;
        }
    }
    out
}

pub(crate) fn changed(name: &str) -> anyhow::Error {
    git_error(format!("{name} changed since it was shown. Select the lines again."), -1)
}

/// The patch cut down to the picked lines (see the module's description), or None when no picked line is a change
/// of `patch`. `reverse`: unstaging (the patch is applied with `--reverse`). Errors when a picked line is not in the
/// patch or shows another text: the file changed since the comparison was read.
pub(crate) fn cut(patch: &FilePatch<'_>, pick: &LinePick, reverse: bool, name: &str) -> Result<Option<Vec<u8>>> {
    let mut removed: HashMap<u32, &str> = HashMap::with_capacity(pick.removed.len());
    for line in &pick.removed {
        removed.insert(line.number, &line.text);
    }
    let mut added: HashMap<u32, &str> = HashMap::with_capacity(pick.added.len());
    for line in &pick.added {
        added.insert(line.number, &line.text);
    }
    let (mut found, mut all) = (0usize, true);
    for line in patch.hunks.iter().flat_map(|hunk| &hunk.lines) {
        let expected = match line.kind {
            Kind::Context => continue,
            Kind::Removed => removed.get(&line.old),
            Kind::Added => added.get(&line.new),
        };
        match expected {
            Some(text) if *text == shown_text(line.body) => found += 1,
            Some(_) => return Err(changed(name)),
            None => all = false,
        }
    }
    if found != pick.len() {
        return Err(changed(name));
    }
    if found == 0 {
        return Ok(None);
    }
    let picked = |line: &Line<'_>| match line.kind {
        Kind::Context => false,
        Kind::Removed => removed.contains_key(&line.old),
        Kind::Added => added.contains_key(&line.new),
    };

    // The header: a creation, a deletion or an edit of the file under its (new) name.
    let creation = patch.new_file_mode.is_some() && (!reverse || all);
    let deletion = patch.deleted_file_mode.is_some() && (reverse || all);
    let mut out: Vec<u8> = Vec::new();
    if creation {
        out.extend_from_slice(patch.diff_line);
        out.extend_from_slice(patch.new_file_mode.unwrap());
        out.extend_from_slice(b"--- /dev/null\n");
        out.extend_from_slice(b"+++ ");
        out.extend_from_slice(patch.new_name.ok_or_else(|| git_error("Git's patch names no file.", -1))?);
        out.push(b'\n');
    } else if deletion {
        out.extend_from_slice(patch.diff_line);
        out.extend_from_slice(patch.deleted_file_mode.unwrap());
        out.extend_from_slice(b"--- ");
        out.extend_from_slice(patch.old_name.ok_or_else(|| git_error("Git's patch names no file.", -1))?);
        out.extend_from_slice(b"\n+++ /dev/null\n");
    } else {
        // "b/name" (or "\"b/name\"", with a tab after a name with spaces): the same name on both sides.
        let (new_side, old_side) = match (patch.new_name, patch.old_name) {
            (Some(name), _) => (name.to_vec(), swap_prefix(name, b'b', b'a')),
            (None, Some(name)) => (swap_prefix(name, b'a', b'b'), name.to_vec()),
            (None, None) => return Err(git_error("Git's patch names no file.", -1)),
        };
        let trim = |name: &[u8]| name.strip_suffix(b"\t").map(<[u8]>::to_vec).unwrap_or_else(|| name.to_vec());
        out.extend_from_slice(b"diff --git ");
        out.extend_from_slice(&trim(&old_side));
        out.push(b' ');
        out.extend_from_slice(&trim(&new_side));
        out.extend_from_slice(b"\n--- ");
        out.extend_from_slice(&old_side);
        out.extend_from_slice(b"\n+++ ");
        out.extend_from_slice(&new_side);
        out.push(b'\n');
    }

    // The hunks. `delta`: what the earlier hunks changed on the side that is counted again.
    let mut delta: i64 = 0;
    let mut any = false;
    let mut body: Vec<u8> = Vec::new();
    for hunk in &patch.hunks {
        body.clear();
        let (mut old_count, mut new_count, mut changes) = (0u32, 0u32, 0usize);
        let emit = |body: &mut Vec<u8>, marker: u8, line: &Line<'_>, with_note: bool| {
            body.push(marker);
            body.extend_from_slice(line.body);
            if !line.body.ends_with(b"\n") {
                body.push(b'\n');
            }
            if with_note && let Some(note) = line.no_newline {
                body.extend_from_slice(note);
                if !note.ends_with(b"\n") {
                    body.push(b'\n');
                }
            }
        };
        // The kind that stays as context when not picked, and the one that is dropped.
        let (kept, dropped) = if reverse { (Kind::Added, Kind::Removed) } else { (Kind::Removed, Kind::Added) };
        // What the side that is built has: context, the kept kind that is not picked and the other one that is.
        let stays = |line: &Line<'_>| line.kind == Kind::Context || picked(line) == (line.kind == dropped);
        for (position, line) in hunk.lines.iter().enumerate() {
            // A last line without a newline gets one when the side that is built has any line after it, or the two would
            // be one line. (No later hunk has lines then: this one was the last of its side.)
            let followed = line.no_newline.is_some() && hunk.lines[position + 1..].iter().any(stays);
            match line.kind {
                Kind::Context => {
                    emit(&mut body, b' ', line, true);
                    old_count += 1;
                    new_count += 1;
                }
                kind if picked(line) => {
                    let with_note = kind == kept || !followed;
                    emit(&mut body, if kind == Kind::Removed { b'-' } else { b'+' }, line, with_note);
                    if kind == Kind::Removed {
                        old_count += 1;
                    } else {
                        new_count += 1;
                    }
                    changes += 1;
                }
                kind if kind == dropped => {}
                _ => {
                    // Kept as context, or removed and added again with its newline.
                    if followed {
                        let (first, second) = if reverse { (b'+', b'-') } else { (b'-', b'+') };
                        emit(&mut body, first, line, true);
                        emit(&mut body, second, line, false);
                        old_count += 1;
                        new_count += 1;
                        changes += 2;
                    } else {
                        emit(&mut body, b' ', line, true);
                        old_count += 1;
                        new_count += 1;
                    }
                }
            }
        }
        if changes == 0 {
            continue;
        }
        any = true;
        // The side Git applies to keeps its numbers; the other follows from the lines before the hunk.
        let (fixed_start, fixed_count, counted) = if reverse {
            (hunk.new_start, hunk.new_count, old_count)
        } else {
            (hunk.old_start, hunk.old_count, new_count)
        };
        let before = i64::from(if fixed_count > 0 { fixed_start.saturating_sub(1) } else { fixed_start }) + delta;
        let counted_start = if counted > 0 { before + 1 } else { before }.max(0) as u32;
        delta += i64::from(counted) - i64::from(fixed_count);
        let (old_start, new_start) = if reverse { (counted_start, fixed_start) } else { (fixed_start, counted_start) };
        out.extend_from_slice(format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@").as_bytes());
        out.extend_from_slice(hunk.section);
        out.push(b'\n');
        out.extend_from_slice(&body);
    }
    Ok(any.then_some(out))
}

/// "b/x" → "a/x", "\"b/x\"" → "\"a/x\"".
fn swap_prefix(name: &[u8], from: u8, to: u8) -> Vec<u8> {
    let mut name = name.to_vec();
    let at = usize::from(name.first() == Some(&b'"'));
    if name.get(at) == Some(&from) && name.get(at + 1) == Some(&b'/') {
        name[at] = to;
    }
    name
}

pub(crate) fn file_name(path: &str) -> &str {
    &path[path.rfind('/').map_or(0, |slash| slash + 1)..]
}

impl Git {
    /// Why the lines of `path` cannot be staged one by one, or None: Git runs a clean or smudge filter on it (LFS), or
    /// converts it with a diff driver's `textconv` for comparison.
    pub fn line_staging_blocker(&self, location: &RepositoryLocation, path: &str) -> Result<Option<String>> {
        if self.is_native() {
            return crate::native_write::staging::line_staging_blocker(self, location, path);
        }
        let worktree = require_worktree(location)?;
        self.line_staging_blocker_in(&worktree, path)
    }

    fn line_staging_blocker_in(&self, worktree: &std::path::Path, path: &str) -> Result<Option<String>> {
        if self.is_native() {
            return crate::native_picks::line_staging_blocker(self, worktree, path).map_err(|decline| {
                crate::process::unsupported_error("check whether lines can be staged", decline.to_string())
            });
        }
        let result = self.run(worktree, &["check-attr", "-z", "filter", "diff", "--", path])?;
        result.ensure_success(&[])?;
        let fields: Vec<&str> = result.output.split('\0').collect();
        let name = file_name(path);
        let named = |value: &str| !matches!(value, "unspecified" | "unset" | "set" | "");
        for record in fields.chunks(3) {
            let [_, attribute, value] = record else { continue };
            if *attribute == "filter" && named(value) {
                return Ok(Some(format!(
                    "Lines of {name} can't be staged one by one: Git runs the “{value}” filter on it. Stage the whole \
                     file."
                )));
            }
            if *attribute == "diff" && named(value) {
                let key = format!("diff.{value}.textconv");
                let config = self.run(worktree, &["config", "--get", &key])?;
                config.ensure_success(&[1])?;
                if config.exit_code == 0 && !config.output.trim().is_empty() {
                    return Ok(Some(format!(
                        "Lines of {name} can't be staged one by one: Git converts it with the “{value}” diff driver. \
                         Stage the whole file."
                    )));
                }
            }
        }
        Ok(None)
    }

    /// Stages the picked lines of an unstaged comparison (`DiffKind::Worktree` or `Untracked`), or unstages those of
    /// a staged one (`DiffKind::Index`), under the repository's write lock. See the module's description.
    pub fn apply_lines(&self, location: &RepositoryLocation, request: &DiffRequest, pick: &LinePick) -> Result<()> {
        let reverse = match request.kind {
            DiffKind::Worktree | DiffKind::Untracked => false,
            DiffKind::Index => true,
            DiffKind::Conflict => {
                return Err(git_error("Resolve the conflict first: a conflicted file is staged whole.", -1));
            }
            DiffKind::Commit => {
                return Err(git_error("Only the lines of a change in this checkout can be staged.", -1));
            }
        };
        if pick.is_empty() {
            return Err(git_error("Select the lines to stage first.", -1));
        }
        let worktree = require_worktree(location)?;
        let name = file_name(&request.path);
        if self.is_native() {
            let cancel = Cancel::new();
            return self.in_write_lock(location, WriteKind::StageLines, &cancel, None, || {
                crate::native_write::staging::apply_lines(self, location, request, pick, &cancel)
            });
        }
        self.in_write_lock(location, WriteKind::StageLines, &Cancel::new(), None, || {
            if let Some(reason) = self.line_staging_blocker_in(&worktree, &request.path)? {
                return Err(git_error(reason, -1));
            }
            let untracked = request.kind == DiffKind::Untracked;
            let options = RunOptions { literal_paths: true, ..Default::default() };
            if untracked {
                // A terminal can change the index despite our in-process lock. Require the exact file, since a
                // directory that took its place would match its children too. Never add and roll back an intent.
                let args = strings(&["ls-files", "--others", "--exclude-standard", "-z", "--", &request.path]);
                let files = self.run_with(&worktree, &args, &options)?;
                files.ensure_success(&[])?;
                if files.output.strip_suffix('\0') != Some(request.path.as_str()) {
                    return Err(changed(name));
                }
            }
            // Read the same patch as the comparison without its display options. A no-index diff exits 1 for
            // differences. Its creation patch lets Git reject an entry staged even after the check above.
            let read = DiffRequest { full_context: false, ignore_whitespace: false, ..request.clone() };
            let args = crate::patch_arguments(&read)?;
            let (exit_code, output, error) = self.process().run_bytes(&worktree, &args, &options)?;
            let no_index_difference = untracked && exit_code == 1 && !output.is_empty();
            if exit_code != 0 && !no_index_difference {
                let message = String::from_utf8_lossy(&error).trim().to_string();
                return Err(git_error(message, exit_code));
            }
            let patch = parse(&output)?;
            if patch.binary {
                return Err(git_error(format!("{name} is a binary file: it is staged whole."), -1));
            }
            if patch.submodule {
                return Err(git_error(format!("{name} is a submodule: it is staged whole."), -1));
            }
            if patch.symlink {
                return Err(git_error(format!("{name} is a symbolic link: it is staged whole."), -1));
            }
            let cut = cut(&patch, pick, reverse, name)?.ok_or_else(|| changed(name))?;
            let mut args = strings(&["apply", "--cached", "--whitespace=nowarn"]);
            if reverse {
                args.push("--reverse".into());
            }
            args.push("-".into());
            let options = RunOptions { input: Some(cut), ..Default::default() };
            self.run_write(&worktree, &args, &options)?.ensure_success(&[])
        })
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::staging::apply_cut;

    fn pick(removed: &[(u32, &str)], added: &[(u32, &str)]) -> LinePick {
        let lines = |items: &[(u32, &str)]| {
            items.iter().map(|(number, text)| PickedLine { number: *number, text: text.to_string() }).collect()
        };
        LinePick { removed: lines(removed), added: lines(added) }
    }

    fn cut_text(patch: &str, pick: &LinePick, reverse: bool) -> Option<String> {
        let parsed = parse(patch.as_bytes()).unwrap();
        cut(&parsed, pick, reverse, "f.txt").unwrap().map(|bytes| String::from_utf8(bytes).unwrap())
    }

    const TWO_HUNKS: &str = "diff --git a/f.txt b/f.txt\nindex 1111111..2222222 100644\n--- a/f.txt\n+++ b/f.txt\n\
        @@ -1,4 +1,5 @@ top\n a\n-b\n+B\n+B2\n c\n d\n@@ -10,3 +11,3 @@\n j\n-k\n+K\n l\n";

    #[test]
    fn unpicked_added_lines_are_dropped_and_unpicked_removed_lines_become_context() {
        let out = cut_text(TWO_HUNKS, &pick(&[], &[(2, "B")]), false).unwrap();
        assert_eq!(
            out,
            "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,5 @@ top\n a\n b\n+B\n c\n d\n"
        );
    }

    #[test]
    fn later_hunks_move_by_what_earlier_hunks_gained() {
        let out = cut_text(TWO_HUNKS, &pick(&[(2, "b"), (11, "k")], &[(2, "B"), (3, "B2"), (12, "K")]), false).unwrap();
        assert!(
            out.contains("@@ -1,4 +1,5 @@ top\n a\n-b\n+B\n+B2\n c\n d\n@@ -10,3 +11,3 @@\n j\n-k\n+K\n l\n"),
            "{out}"
        );
        // Only the second hunk: it keeps its old start, and its new start is the old one (nothing gained before).
        let out = cut_text(TWO_HUNKS, &pick(&[(11, "k")], &[]), false).unwrap();
        assert!(out.ends_with("@@ -10,3 +10,2 @@\n j\n-k\n l\n"), "{out}");
    }

    #[test]
    fn unstaging_mirrors_staging_and_keeps_the_new_side() {
        // Unstage only "+B2": "+B" stays as context, "-b" is dropped; the new side (the index) keeps its numbers.
        let out = cut_text(TWO_HUNKS, &pick(&[], &[(3, "B2")]), true).unwrap();
        assert!(out.ends_with("@@ -1,4 +1,5 @@ top\n a\n B\n+B2\n c\n d\n"), "{out}");
        let out = cut_text(TWO_HUNKS, &pick(&[(11, "k")], &[]), true).unwrap();
        assert!(out.ends_with("@@ -11,4 +11,3 @@\n j\n-k\n K\n l\n"), "{out}");
    }

    #[test]
    fn a_changed_text_or_a_missing_line_is_refused() {
        let parsed = parse(TWO_HUNKS.as_bytes()).unwrap();
        assert!(cut(&parsed, &pick(&[], &[(2, "b")]), false, "f.txt").is_err());
        assert!(cut(&parsed, &pick(&[], &[(7, "x")]), false, "f.txt").is_err());
    }

    #[test]
    fn a_last_line_without_newline_gets_one_when_lines_follow_it() {
        let patch = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,3 @@\n a\n-b\n\
            \\ No newline at end of file\n+b\n+c\n\\ No newline at end of file\n";
        let out = cut_text(patch, &pick(&[], &[(3, "c")]), false).unwrap();
        assert!(
            out.ends_with(
                "@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n\\ No newline at end of file\n"
            ),
            "{out}"
        );
        // The removal alone: the old last line goes, the note goes with it.
        let out = cut_text(patch, &pick(&[(2, "b")], &[]), false).unwrap();
        assert!(out.ends_with("@@ -1,2 +1,1 @@\n a\n-b\n\\ No newline at end of file\n"), "{out}");
    }

    /// Every file of up to three lines out of three texts, with and without a line feed at its end, against every other;
    /// every choice of the changed lines, staged and unstaged; as an edit, and as a new and a deleted file. The file then
    /// has the lines that stay and those that were picked, each on a line of its own. It ends as its last line ends on the
    /// side it comes from: without a line feed only when that line is the last one there and has none.
    #[test]
    fn picked_lines_never_join_or_repeat_others_at_the_end_of_a_file() {
        let mut lists: Vec<Vec<&str>> = vec![Vec::new()];
        for count in 0..3 {
            let longer = lists
                .iter()
                .filter(|list| list.len() == count)
                .flat_map(|list| ["a", "b", "c"].map(|text| list.iter().copied().chain([text]).collect::<Vec<_>>()));
            lists.extend(longer.collect::<Vec<_>>());
        }
        let files: Vec<String> =
            lists.iter().map(|list| list.join("\n")).flat_map(|text| [format!("{text}\n"), text]).skip(1).collect();
        let (mut cases, mut wrong) = (0, Vec::new());
        for (old, new) in files.iter().flat_map(|old| files.iter().map(move |new| (old, new))) {
            if old == new {
                continue;
            }
            let mut patch =
                git2::Patch::from_buffers(old.as_bytes(), None, new.as_bytes(), None, None).expect("a patch");
            // what the patch says of each line, read without `parse`
            let mut lines: Vec<(char, u32, String)> = Vec::new();
            for hunk in 0..patch.num_hunks() {
                for at in 0..patch.num_lines_in_hunk(hunk).unwrap() {
                    let line = patch.line_in_hunk(hunk, at).unwrap();
                    let number = if line.origin() == '+' { line.new_lineno() } else { line.old_lineno() };
                    if matches!(line.origin(), ' ' | '+' | '-') {
                        lines.push((
                            line.origin(),
                            number.unwrap(),
                            String::from_utf8(line.content().to_vec()).unwrap(),
                        ));
                    }
                }
            }
            let printed = patch.to_buf().unwrap();
            let printed = printed.as_str().unwrap();
            let hunks = &printed[printed.find("@@ ").unwrap()..];
            let mut heads = vec!["--- a/f\n+++ b/f\n"];
            heads.extend(old.is_empty().then_some("new file mode 100644\n--- /dev/null\n+++ b/f\n"));
            heads.extend(new.is_empty().then_some("deleted file mode 100644\n--- a/f\n+++ /dev/null\n"));
            let changed: Vec<usize> = (0..lines.len()).filter(|at| lines[*at].0 != ' ').collect();
            for (head, reverse) in heads.iter().flat_map(|head| [(head, false), (head, true)]) {
                let text = format!("diff --git a/f b/f\n{head}{hunks}");
                let parsed = parse(text.as_bytes()).unwrap();
                for choice in 1..1u32 << changed.len() {
                    let is_picked =
                        |at: usize| changed.iter().position(|one| *one == at).is_some_and(|n| choice >> n & 1 == 1);
                    let mut pick = LinePick::default();
                    let mut left: Vec<&str> = Vec::new();
                    for (at, (mark, number, text)) in lines.iter().enumerate() {
                        let line = PickedLine { number: *number, text: text.trim_end_matches('\n').to_string() };
                        match mark {
                            '+' if is_picked(at) => pick.added.push(line),
                            '-' if is_picked(at) => pick.removed.push(line),
                            _ => {}
                        }
                        let is_there = if reverse { '+' } else { '-' };
                        if *mark == ' ' || is_picked(at) != (*mark == is_there) {
                            left.push(text);
                        }
                    }
                    let mut wanted = left.iter().map(|text| text.trim_end_matches('\n')).collect::<Vec<_>>().join("\n");
                    if left.last().is_some_and(|last| last.ends_with('\n')) {
                        wanted.push('\n');
                    }
                    let made = cut(&parsed, &pick, reverse, "f").and_then(|cut| {
                        let base = if reverse { new } else { old };
                        apply_cut(base.as_bytes(), &parse(&cut.expect("a change")).unwrap(), reverse, "f")
                    });
                    let made = made.map(|bytes| String::from_utf8(bytes).unwrap()).map_err(|error| error.to_string());
                    cases += 1;
                    if made.as_ref() != Ok(&wanted) {
                        let act = if reverse { "unstage" } else { "stage" };
                        wrong.push(format!("{old:?} -> {new:?}, {act} {pick:?}: {made:?}, not {wanted:?}"));
                    }
                }
            }
        }
        assert!(cases > 100_000, "only {cases} cases");
        assert!(wrong.is_empty(), "{} of {cases} are wrong:\n{}", wrong.len(), wrong[..wrong.len().min(20)].join("\n"));
    }

    #[test]
    fn tabs_and_carriage_returns_match_the_shown_text_and_pass_through() {
        let patch = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1,2 @@\n a\r\n+\tx\r\n";
        let out = cut_text(patch, &pick(&[], &[(2, "    x")]), false).unwrap();
        assert!(out.ends_with("@@ -1,1 +1,2 @@\n a\r\n+\tx\r\n"), "{out:?}");
    }

    #[test]
    fn new_files_stay_creations_and_deletions_stay_deletions_when_whole() {
        let new = "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0000000..1234567\n--- /dev/null\n\
            +++ b/n.txt\n@@ -0,0 +1,3 @@\n+x\n+y\n+z\n";
        let out = cut_text(new, &pick(&[], &[(1, "x"), (3, "z")]), false).unwrap();
        assert_eq!(
            out,
            "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+x\n+z\n"
        );
        // Unstaging part of a staged new file edits it; all of it undoes the creation.
        let out = cut_text(new, &pick(&[], &[(2, "y")]), true).unwrap();
        assert_eq!(out, "diff --git a/n.txt b/n.txt\n--- a/n.txt\n+++ b/n.txt\n@@ -1,2 +1,3 @@\n x\n+y\n z\n");
        let out = cut_text(new, &pick(&[], &[(1, "x"), (2, "y"), (3, "z")]), true).unwrap();
        assert!(out.starts_with("diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n"), "{out}");

        let deleted = "diff --git a/d.txt b/d.txt\ndeleted file mode 100644\nindex 1234567..0000000\n--- a/d.txt\n\
            +++ /dev/null\n@@ -1,3 +0,0 @@\n-x\n-y\n-z\n";
        let out = cut_text(deleted, &pick(&[(2, "y")], &[]), false).unwrap();
        assert_eq!(out, "diff --git a/d.txt b/d.txt\n--- a/d.txt\n+++ b/d.txt\n@@ -1,3 +1,2 @@\n x\n-y\n z\n");
        let out = cut_text(deleted, &pick(&[(1, "x"), (2, "y"), (3, "z")], &[]), false).unwrap();
        assert!(out.contains("deleted file mode 100644\n--- a/d.txt\n+++ /dev/null\n@@ -1,3 +0,0 @@\n"), "{out}");
        // Unstaging lines of a staged deletion recreates the file with them.
        let out = cut_text(deleted, &pick(&[(1, "x"), (3, "z")], &[]), true).unwrap();
        assert!(out.ends_with("+++ /dev/null\n@@ -1,2 +0,0 @@\n-x\n-z\n"), "{out}");
    }

    #[test]
    fn a_rename_is_edited_under_its_new_name_and_modes_are_left_out() {
        let patch = "diff --git a/old name.txt b/new name.txt\nold mode 100644\nnew mode 100755\n\
            similarity index 80%\nrename from old name.txt\nrename to new name.txt\nindex 1..2\n\
            --- a/old name.txt\t\n+++ b/new name.txt\t\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n";
        let out = cut_text(patch, &pick(&[], &[(2, "c")]), true).unwrap();
        assert_eq!(
            out,
            "diff --git a/new name.txt b/new name.txt\n--- a/new name.txt\t\n+++ b/new name.txt\t\n\
             @@ -1,1 +1,2 @@\n a\n+c\n"
        );
        assert_eq!(swap_prefix(b"\"b/caf\\303\\251\"", b'b', b'a'), b"\"a/caf\\303\\251\"");
    }

    #[test]
    fn binary_submodule_and_link_patches_are_recognized() {
        let binary = parse(b"diff --git a/x b/x\nindex 1..2 100644\nBinary files a/x and b/x differ\n").unwrap();
        assert!(binary.binary && binary.hunks.is_empty());
        let link = parse(b"diff --git a/l b/l\nindex 1..2 120000\n--- a/l\n+++ b/l\n@@ -1 +1 @@\n-x\n+y\n").unwrap();
        assert!(link.symlink);
        let (deleted, new) =
            ("deleted file mode 100644\n--- a/l\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n", "new file mode ");
        for (mode, kind) in [("120000", (true, false)), ("160000", (false, true))] {
            let both = format!("diff --git a/l b/l\n{deleted}diff --git a/l b/l\n{new}{mode}\n@@ -0,0 +1 @@\n+y\n");
            let both = parse(both.as_bytes()).unwrap();
            assert_eq!((both.symlink, both.submodule), kind);
        }
        let two_files = format!("diff --git a/l b/l\n{deleted}diff --git a/m b/m\n{new}100644\n@@ -0,0 +1 @@\n+y\n");
        assert!(parse(two_files.as_bytes()).is_err());
        let module = parse(b"diff --git a/m b/m\nindex 1..2 160000\n--- a/m\n+++ b/m\n@@ -1 +1 @@\n-x\n+y\n").unwrap();
        assert!(module.submodule);
    }
}
