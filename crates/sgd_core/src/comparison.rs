//! The comparison reads of `Git`: the patch of one file, its export and the text of a side for syntax colouring.
//! Split out of `lib.rs` without a change of behaviour.

use crate::cancel::Cancel;
use crate::errors::{busy_error, unsupported_error};
use crate::model::*;
use crate::parse::*;
use crate::paths::full_path;
use crate::{Git, native_patch, source_text};
use anyhow::Result;
use std::path::Path;

impl Git {
    /// What a read that did not answer means here. `Unsupported`: the reason. A file or the index that was busy or changing
    /// is `Busy` ("try again"), and a file that could not be read is that error: neither is "not supported".
    fn stopped(&self, operation: &str, stop: native_patch::Stop) -> Result<String> {
        match stop {
            native_patch::Stop::Busy(reason) => Err(busy_error(operation, reason)),
            native_patch::Stop::Failed(message) => Err(anyhow::anyhow!(message)),
            other => Ok(other.reason().to_string()),
        }
    }

    /// The patch for one file, complete (no line limit). C#: `ReadPreviewDiffLinesAsync(location, request,
    /// PatchReadOptions.Complete)`: byte-identical to `git diff`'s output when every guard holds (`native_patch`), otherwise
    /// refused by name.
    pub fn patch(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        self.patch_as_said(location, request)
            .map_err(|error| crate::partial_clone::told_read(location, "the patch of a file", error))
    }

    fn patch_as_said(&self, location: &RepositoryLocation, request: &DiffRequest) -> Result<Vec<PatchLine>> {
        let declined = match native_patch::try_patch(self, location, request) {
            Ok(text) => {
                return Ok(parse_patch(split_patch_lines(&text, 1024 * 1024)));
            }
            Err(stop) => self.stopped("the patch of a file", stop)?,
        };
        Err(unsupported_error("read the patch of a file", declined))
    }

    /// Writes the full patch of `request` to `destination`, the bytes `git diff` would write (the user's
    /// `diff.suppressBlankEmpty` kept). The whole text is made before the first byte is written, so a decline or a cancel
    /// before then leaves `destination` untouched, and it is written in chunks with the token checked between them. What
    /// cannot be made is `Unsupported`. The caller owns the destination: it writes to a temporary file and moves it over the
    /// target only on success.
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
        let declined = match native_patch::try_export_patch_to_show(self, location, request) {
            Ok(text) => {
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
            Err(stop) => self.stopped("the patch of a file", stop)?,
        };
        Err(unsupported_error("export the patch of a file", declined))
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
        if let Some(text) = native_patch::try_blob_side(self, location, request, revision, &path) {
            return Ok(text);
        }
        Err(unsupported_error(
            "read the text of a file for syntax colouring",
            native_patch::explain_side_decline(self, location, request),
        ))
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
