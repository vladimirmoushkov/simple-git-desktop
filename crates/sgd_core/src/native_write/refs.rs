//! Ref reads and updates shared by the write operations. Every update names the value it expects to replace and is
//! checked by libgit2 under the ref's own lock (`reference_matching`, the create-only `reference`, a transaction for a
//! delete); `force` is never used for an update. A mismatch is a [`LockHeld`](super::LockHeld)-free, plain error
//! "the branch moved", so a competing writer that won is never overwritten.

use crate::process::git_error;
use anyhow::Result;
use git2::{ErrorCode, Oid, Repository};

/// What HEAD is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    /// On a branch (`refs/heads/<name>`); `target` is None while the branch is unborn.
    Branch {
        name: String,
        target: Option<Oid>,
    },
    Detached(Oid),
}

impl HeadState {
    pub fn read(repo: &Repository) -> Result<HeadState> {
        let head = match repo.find_reference("HEAD") {
            Ok(head) => head,
            Err(e) => return Err(super::fatal(&e)),
        };
        match head.symbolic_target() {
            Ok(Some(target)) => {
                let name = target.strip_prefix("refs/heads/").unwrap_or(target).to_string();
                let id = match repo.refname_to_id(target) {
                    Ok(id) => Some(id),
                    Err(e) if e.code() == ErrorCode::NotFound => None,
                    Err(e) => return Err(super::fatal(&e)),
                };
                Ok(HeadState::Branch { name, target: id })
            }
            Err(e) => Err(super::fatal(&e)),
            Ok(None) => match head.target() {
                Some(id) => Ok(HeadState::Detached(id)),
                None => Err(git_error("fatal: HEAD does not name a commit", 128)),
            },
        }
    }

    /// The commit HEAD resolves to, None when unborn.
    pub fn commit(&self) -> Option<Oid> {
        match self {
            HeadState::Branch { target, .. } => *target,
            HeadState::Detached(id) => Some(*id),
        }
    }

    /// How Git names HEAD in "checkout: moving from <this> to <that>": the branch's short name, or the full id.
    pub fn reflog_name(&self) -> String {
        match self {
            HeadState::Branch { name, .. } => name.clone(),
            HeadState::Detached(id) => id.to_string(),
        }
    }
}

/// The text after `commit: ` in a reflog entry: the first line of the message (Git does not join the lines of the
/// first paragraph here, unlike `%s`; runs of whitespace, tabs included, become one space; the oracle tests compare it).
pub fn subject(message: &str) -> String {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// A ref update lost to a competing writer, in Git's words.
pub fn moved(name: &str) -> anyhow::Error {
    git_error(format!("fatal: cannot lock ref '{name}': is at a different value than expected"), 128)
}

#[cfg(test)]
mod tests {
    use super::subject;

    #[test]
    fn subjects_are_the_first_paragraph_on_one_line() {
        assert_eq!(subject("one\n\nbody"), "one");
        assert_eq!(subject("one\ntwo\n\nbody"), "one");
        assert_eq!(subject("\n  padded  \n"), "padded");
        assert_eq!(subject("tab\tseparated  \t\n"), "tab separated");
    }
}
