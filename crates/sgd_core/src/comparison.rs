//! The comparison reads of `Git`: the patch of one file, its export and the text of a side for syntax colouring.
//! Split out of `lib.rs` without a change of behaviour.

use crate::cancel::Cancel;
use crate::model::*;
use crate::parse::*;
use crate::process::*;
use crate::{Git, native, native_patch, source_text};
use anyhow::Result;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many Git programs the comparison reads in this process have started (the command route of `patch`,
/// `export_diff` and `side_text`). Always zero for the built-in engine, which has no command route. A diagnostic
/// reads it before and after a request to count its children (`sgd_workspace`'s comparison timings).
static COMMAND_CHILDREN: AtomicU64 = AtomicU64::new(0);

fn child_started(count: u64) {
    COMMAND_CHILDREN.fetch_add(count, Ordering::Relaxed);
}

impl Git {
    /// What a route that did not answer means here. `Unsupported`: the reason a command Git is asked instead for (and
    /// the built-in engine reports). A file or the index that was busy or changing is `Busy` for the built-in engine
    /// ("try again"), and a file that could not be read is that error: neither is "not supported". A command Git asks
    /// Git itself in both cases and shows Git's own message.
    fn route_stopped(&self, operation: &str, stop: native_patch::Stop) -> Result<String> {
        match stop {
            native_patch::Stop::Busy(reason) if self.is_native() => Err(busy_error(operation, reason)),
            native_patch::Stop::Failed(message) if self.is_native() => Err(anyhow::anyhow!(message)),
            other => Ok(other.reason().to_string()),
        }
    }

    /// The number of Git programs the comparison reads have started so far (see `COMMAND_CHILDREN`).
    pub fn comparison_children() -> u64 {
        COMMAND_CHILDREN.load(Ordering::Relaxed)
    }

    /// The patch for one file, complete (no line limit). C#: `ReadPreviewDiffLinesAsync(location, request,
    /// PatchReadOptions.Complete)`: a small text file's working or commit patch is made in-process when every guard
    /// holds (`native_patch`), byte-identical to Git's output; otherwise `git diff`.
    pub fn patch(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        self.patch_as_said(location, request)
            .map_err(|error| crate::partial_clone::told_read(location, "the patch of a file", error))
    }

    fn patch_as_said(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        let mut declined = None;
        if self.read_options().patch != native::ReadRoute::Command {
            match native_patch::try_patch(self, location, request) {
                Ok(text) => {
                    self.used("patch", true);
                    return Ok(parse_patch(&split_patch_lines(&text, 1024 * 1024)));
                }
                Err(stop) => declined = Some(self.route_stopped("the patch of a file", stop)?),
            }
        }
        self.used("patch", false);
        self.no_command_route("read the patch of a file", || {
            declined.unwrap_or_else(|| "the read is set to the command-line route, which is turned off".to_string())
        })?;
        let args = display_arguments(request)?;
        let options = RunOptions { literal_paths: true, ..Default::default() };
        child_started(1);
        let result = self.run_with(&request.directory, &args, &options)?;
        result.ensure_success(if request.kind == DiffKind::Untracked { &[1] } else { &[] })?;
        // PatchReadOptions.Complete: lines up to 1 MiB of characters, carriage returns kept.
        Ok(parse_patch(&split_patch_lines(&result.output, 1024 * 1024)))
    }

    /// Writes the full patch of `request` (Git's own output, no limits) to `destination` while Git runs. Untracked
    /// files compare with `/dev/null`, where Git's exit code 1 means "different". Cancelling stops Git. C#:
    /// `ExportDiffAsync`.
    pub fn export_diff(
        &self,
        request: &DiffRequest,
        destination: &mut dyn std::io::Write,
        cancel: Option<&Cancel>,
    ) -> Result<()> {
        let args = patch_arguments(request)?;
        child_started(1);
        self.process().copy_output(&request.directory, &args, destination, request.kind == DiffKind::Untracked, cancel)
    }

    /// Writes the full patch of `request` to `destination`, the bytes `git diff` would write (the user's
    /// `diff.suppressBlankEmpty` kept). A supported file is made in-process: the whole text is made before the first
    /// byte is written, so a decline or a cancel before then leaves `destination` untouched, and it is written in
    /// chunks with the token checked between them. Anything else is `Unsupported` for the built-in engine, and `git
    /// diff` (`export_diff`) for a command Git. The caller owns the destination: it writes to a temporary file and
    /// moves it over the target only on success.
    pub fn export_patch(
        &self,
        location: &RepositoryLocation,
        request: &DiffRequest,
        destination: &mut dyn std::io::Write,
        cancel: Option<&Cancel>,
    ) -> Result<()> {
        self.export_patch_as_said(location, request, destination, cancel)
            .map_err(|error| crate::partial_clone::told_read(location, "the patch of a file", error))
    }

    fn export_patch_as_said(
        &self,
        location: &RepositoryLocation,
        request: &DiffRequest,
        destination: &mut dyn std::io::Write,
        cancel: Option<&Cancel>,
    ) -> Result<()> {
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        let mut declined = None;
        if self.read_options().patch != native::ReadRoute::Command {
            match native_patch::try_export_patch(self, location, request) {
                Ok(text) => {
                    self.used("export", true);
                    for chunk in text.chunks(64 * 1024) {
                        if let Some(cancel) = cancel {
                            cancel.check()?;
                        }
                        destination.write_all(chunk)?;
                    }
                    if let Some(cancel) = cancel {
                        cancel.check()?;
                    }
                    return Ok(());
                }
                Err(stop) => declined = Some(self.route_stopped("the patch of a file", stop)?),
            }
        }
        self.no_command_route("export the patch of a file", || {
            declined.unwrap_or_else(|| "the read is set to the command-line route, which is turned off".to_string())
        })?;
        self.used("export", false);
        self.export_diff(request, destination, cancel)
    }

    /// Full text of one side for syntax colouring (None when binary or over the limits). C#: `ReadDiffSideAsync`.
    pub fn side_text(
        &self,
        location: &RepositoryLocation,
        request: &DiffRequest,
        new_side: bool,
    ) -> Result<Option<String>> {
        const SYNTAX_SOURCE_LIMIT: u64 = 2 * 1024 * 1024;
        let old = !new_side;
        let path =
            if old { request.old_path.clone().unwrap_or_else(|| request.path.clone()) } else { request.path.clone() };
        if !old && matches!(request.kind, DiffKind::Worktree | DiffKind::Untracked | DiffKind::Conflict) {
            let file = full_path(request.directory.join(&path));
            let directory = full_path(&request.directory);
            if !file.starts_with(&directory) || file == directory {
                return Ok(None);
            }
            // not through a symbolic link above the file: Git shows such a file as deleted
            if crate::native_write::leading_link::leading_link(&request.directory, &path).is_some() {
                return Ok(None);
            }
            return Ok(read_working_file(&file, SYNTAX_SOURCE_LIMIT));
        }
        let revision: Option<&str> = match request.kind {
            DiffKind::Untracked => None,
            DiffKind::Worktree => Some(""),
            DiffKind::Index => Some(if old { "HEAD" } else { "" }),
            DiffKind::Conflict => Some("HEAD"),
            DiffKind::Commit => {
                if old {
                    request.parent.as_deref()
                } else {
                    request.commit.as_deref()
                }
            }
        };
        let Some(revision) = revision else { return Ok(None) };
        if self.read_options().patch != native::ReadRoute::Command
            && let Some(text) = native_patch::try_blob_side(self, location, request, revision, &path)
        {
            return Ok(text);
        }
        self.no_command_route("read the text of a file for syntax colouring", || {
            native_patch::explain_side_decline(self, location, request)
        })?;
        let spec = format!("{revision}:{path}");
        child_started(2);
        let size = self.run(&request.directory, &["cat-file", "-s", &spec])?;
        let Ok(bytes) = size.output.trim().parse::<u64>() else { return Ok(None) };
        if size.exit_code != 0 || bytes > SYNTAX_SOURCE_LIMIT {
            return Ok(None);
        }
        let (exit_code, body, _) = self.inner.process.run_bytes(
            &request.directory,
            &["cat-file".to_string(), "blob".to_string(), spec],
            &RunOptions { output_limit: Some(SYNTAX_SOURCE_LIMIT as usize + 1), ..Default::default() },
        )?;
        Ok(if exit_code == 0 { source_text::syntax_source(&body) } else { None })
    }
}

/// C#: the working-file branch of `ReadDiffSideAsync`: at most 2 MiB, no link, decoded like a `StreamReader` (byte order
/// marks honoured, see `source_text`), no NUL.
fn read_working_file(path: &Path, limit: u64) -> Option<String> {
    use std::io::Read;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    // One byte more than the limit is read at most: a file that grew since the check is never read whole.
    let mut bytes = Vec::new();
    crate::plain_file::open(path).ok()?.take(limit.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    source_text::syntax_source(&bytes)
}

/// `patch_arguments` for a patch that is parsed for display (`Git::patch`). `diff.suppressBlankEmpty` is forced off:
/// with it Git prints a blank context line as an empty line, which the parser reads as the end of a hunk (and the
/// line numbers after it shift). An exported patch (`export_diff`) keeps the user's setting.
pub(crate) fn display_arguments(request: &DiffRequest) -> Result<Vec<String>> {
    let mut args = vec!["-c".to_string(), "diff.suppressBlankEmpty=false".to_string()];
    args.extend(patch_arguments(request)?);
    Ok(args)
}

/// C#: `PatchArguments`.
pub(crate) fn patch_arguments(request: &DiffRequest) -> Result<Vec<String>> {
    let mut flags: Vec<String> = [
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--diff-algorithm=myers",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
        "--submodule=short",
        "-M",
        "-l500",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    flags.push(if request.full_context { "--unified=1000000".into() } else { "--unified=3".into() });
    if request.ignore_whitespace {
        flags.push("--ignore-all-space".into());
    }
    let paths: Vec<String> = match &request.old_path {
        Some(old) if *old != request.path => vec![old.clone(), request.path.clone()],
        _ => vec![request.path.clone()],
    };
    let mut args: Vec<String> = Vec::new();
    match request.kind {
        DiffKind::Untracked => {
            args.extend(["diff".to_string(), "--no-index".to_string()]);
            args.extend(flags);
            args.extend(["--".to_string(), "/dev/null".to_string(), request.path.clone()]);
        }
        DiffKind::Commit => {
            let commit = request.commit.as_deref().unwrap_or("");
            ensure_object_id(commit)?;
            match &request.parent {
                None => {
                    args.extend(["diff-tree", "--root", "--no-commit-id", "-r", "-p"].map(String::from));
                    args.extend(flags);
                    args.push(commit.to_string());
                }
                Some(parent) => {
                    ensure_object_id(parent)?;
                    args.push("diff".into());
                    args.extend(flags);
                    args.push(parent.clone());
                    args.push(commit.to_string());
                }
            }
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Index => {
            args.extend(["diff".to_string(), "--cached".to_string()]);
            args.extend(flags);
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Conflict => {
            // Unmerged: plain "git diff" prints a combined diff; against HEAD the conflict markers are added lines.
            args.push("diff".into());
            args.extend(flags);
            args.push("HEAD".into());
            args.push("--".into());
            args.extend(paths);
        }
        DiffKind::Worktree => {
            args.push("diff".into());
            args.extend(flags);
            args.push("--".into());
            args.extend(paths);
        }
    }
    Ok(args)
}
