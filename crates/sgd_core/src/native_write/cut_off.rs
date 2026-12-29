//! A history that was cut off (`git clone --depth`, `git fetch --depth`). The commit at the cut names parents, but neither Git
//! nor libgit2 shows them, so that it looks like the first commit of the repository to whoever asks for parents alone. A write
//! that goes by "there is nothing before it" asks here; what it must not do then is in `tests/native_cut_history.rs`.

use crate::process::unsupported_error;
use anyhow::Result;
use git2::Commit;

/// Whether `commit` is without parents only because the history was cut off before it. (A list of cuts that cannot be read
/// leaves the parents to be seen, and they are found missing.)
fn is_at_a_cut(commit: &Commit<'_>) -> bool {
    commit.parent_count() == 0
        && commit.raw_header_bytes().split(|byte| *byte == b'\n').any(|line| line.starts_with(b"parent "))
}

/// For a write that takes a commit without parents for the first one of the history. Nothing may have been written yet.
pub(super) fn refuse_at_a_cut(commit: &Commit<'_>, operation: &str) -> Result<()> {
    if !is_at_a_cut(commit) {
        return Ok(());
    }
    let id = commit.id().to_string();
    Err(unsupported_error(
        operation,
        format!(
            "the history of this clone was cut off before commit {} (a clone with --depth). Nothing was changed. In a \
             terminal, `git fetch --unshallow` gets the rest of it",
            &id[..7]
        ),
    ))
}
