//! What a sparse checkout adds to a write that brings the index, and maybe the files, to another tree.

use crate::process::unsupported_error;
use anyhow::Result;
use git2::Index;
use std::io::ErrorKind;
use std::path::Path;

pub(super) const EXTENDED: u16 = 0x4000;
pub(super) const SKIP_WORKTREE: u16 = 0x4000;

/// Refuses while a link stands in the place of a folder above a left-out file and something behind it has the file's
/// name. Git follows such a link, takes the file for one that is there again and shows it as deleted; here a link is
/// never followed (see `sparse`), so what comes out would not be Git's. A link that hides no such name is no obstacle.
///
/// `index` is the one of the transaction, whose entries have lost the bit where their file is there.
pub(super) fn refuse_names_behind_a_link(workdir: &Path, index: &Index, operation: &str) -> Result<()> {
    // the entries of a folder follow each other
    let mut last: Option<(String, Option<String>)> = None;
    for entry in index.iter().filter(|entry| entry.flags_extended & SKIP_WORKTREE != 0) {
        let Ok(path) = std::str::from_utf8(&entry.path) else { continue };
        let Some((folder, _)) = path.rsplit_once('/') else { continue };
        if last.as_ref().is_none_or(|(known, _)| known != folder) {
            last = Some((folder.to_string(), super::leading_link::leading_link(workdir, path)));
        }
        let Some((_, Some(link))) = &last else { continue };
        let why = match std::fs::symlink_metadata(workdir.join(path)) {
            Ok(_) => format!("something behind it has the name of '{path}'"),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => continue,
            Err(error) => format!("whether '{path}' is behind it cannot be told ({error})"),
        };
        return Err(unsupported_error(
            operation,
            format!(
                "the link '{link}' stands in the place of a folder outside the sparse checkout, and {why}; nothing was \
                 changed. Move the link away and try again"
            ),
        ));
    }
    Ok(())
}
