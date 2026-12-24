//! Errors of the Git engine: what a failed or refused read says, and what a read that cannot be done here is called.
//! (Moved out of `process.rs`, which the shipped build no longer needs: nothing here starts a program.)

use anyhow::Result;

/// An error from Git (C#: `GitException`).
#[derive(Debug, Clone)]
pub struct GitError {
    pub message: String,
    pub exit_code: i32,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}

pub(crate) fn git_error(message: impl Into<String>, exit_code: i32) -> anyhow::Error {
    anyhow::Error::new(GitError { message: message.into(), exit_code })
}

/// A read or write the built-in Git engine cannot do yet. It is the error of every operation that would need a Git
/// program when none is used (`Git::native`), and of an in-process read that declines in that mode: the app shows it
/// as it shows any error, never as "Git was not found" and never as an answer (a clean checkout) that was not read.
/// [`unsupported`] finds it in an `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// What was asked, as a phrase that follows "can't" ("read the status", "read the history", "do \"fetch\"").
    pub operation: String,
    /// What is missing, or why the in-process read declined ("the index has more than 12000 entries").
    pub requirement: String,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Simple Git Desktop can't {} yet: {}.", self.operation, self.requirement)
    }
}

impl std::error::Error for Unsupported {}

/// The `Unsupported` inside `error`, if that is what it is (and not a Git error, a cancellation or an I/O error).
pub fn unsupported(error: &anyhow::Error) -> Option<&Unsupported> {
    error.chain().find_map(|cause| cause.downcast_ref::<Unsupported>())
}

pub(crate) fn unsupported_error(operation: impl Into<String>, requirement: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Unsupported { operation: operation.into(), requirement: requirement.into() })
}

/// What is said when a pattern match of the repository is given up at its bound.
pub(crate) const MATCH_LIMIT: &str = "a pattern in this repository takes more work to match than the built-in engine \
                                      does; nothing was changed";

/// The same as the reason of a read that is declined. [`tells_match_limit`] knows it again.
pub(crate) const MATCH_LIMIT_READ: &str = "a pattern takes more work to match than the built-in engine does";

pub(crate) fn tells_match_limit(reason: &str) -> bool {
    reason.contains("takes more work to match than the built-in engine does")
}

/// The refusal by name for an error of libgit2 that gave a pattern match up; None for any other.
pub(crate) fn match_limit(operation: &str, error: &git2::Error) -> Option<anyhow::Error> {
    error.is_match_limit().then(|| unsupported_error(operation, MATCH_LIMIT))
}

/// [`match_limit`] for an error that has been passed on as it came.
pub(crate) fn match_limit_in(operation: &str, error: anyhow::Error) -> anyhow::Error {
    match error.chain().find_map(|cause| cause.downcast_ref::<git2::Error>()) {
        Some(cause) if cause.is_match_limit() => unsupported_error(operation, MATCH_LIMIT),
        _ => error,
    }
}

/// A read that could not finish because the repository changed under it or another Git program was writing to it
/// ("try again"), as opposed to a read the built-in engine cannot do ([`Unsupported`]). The next refresh recovers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    /// What was asked, in words a person reads ("status").
    pub operation: String,
    /// What was seen ("the index changed while it was read").
    pub reason: String,
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Another program is using the repository or one of its files, so {} could not be read ({}). Press F5 to read it again.",
            self.operation, self.reason
        )
    }
}

impl std::error::Error for Busy {}

/// The `Busy` inside `error`, if that is what it is.
pub fn busy(error: &anyhow::Error) -> Option<&Busy> {
    error.chain().find_map(|cause| cause.downcast_ref::<Busy>())
}

pub(crate) fn busy_error(operation: impl Into<String>, reason: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Busy { operation: operation.into(), reason: reason.into() })
}

/// Why an in-process read declined (the reason `Unsupported` carries in native mode; the command route ignores it).
/// A transient decline (a race with another writer) is `Busy` in native mode, never `Unsupported`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decline {
    reason: String,
    transient: bool,
}

impl Decline {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Decline { reason: reason.into(), transient: false }
    }

    /// The repository changed during the read, or another Git program held it: a retry can succeed.
    pub(crate) fn transient(reason: impl Into<String>) -> Self {
        Decline { reason: reason.into(), transient: true }
    }

    pub(crate) fn reason(&self) -> &str {
        &self.reason
    }

    pub(crate) fn is_transient(&self) -> bool {
        self.transient
    }
}

impl std::fmt::Display for Decline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// `None` and `Err` become a [`Decline`] with a reason.
pub(crate) trait OrDecline<T> {
    fn or_decline(self, reason: &str) -> Result<T, Decline>;
}

impl<T> OrDecline<T> for Option<T> {
    fn or_decline(self, reason: &str) -> Result<T, Decline> {
        self.ok_or_else(|| Decline::new(reason))
    }
}

impl<T, E> OrDecline<T> for Result<T, E> {
    fn or_decline(self, reason: &str) -> Result<T, Decline> {
        self.map_err(|_| Decline::new(reason))
    }
}

/// Removes the user info from URLs in an error message (C#: `GitProcess.SafeError`, `(?i)(https?://)[^\s/@]+@`).
pub(crate) fn safe_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    let mut result = String::with_capacity(message.len());
    let mut position = 0;
    while position < message.len() {
        let rest = &lower[position..];
        let scheme = if rest.starts_with("https://") {
            Some(8)
        } else if rest.starts_with("http://") {
            Some(7)
        } else {
            None
        };
        if let Some(length) = scheme {
            let after = position + length;
            let tail = &message[after..];
            let user_end = tail.find(|c: char| c.is_whitespace() || c == '/' || c == '@').unwrap_or(tail.len());
            result.push_str(&message[position..after]);
            if user_end > 0 && tail[user_end..].starts_with('@') {
                position = after + user_end + 1;
            } else {
                position = after;
            }
            continue;
        }
        let ch = message[position..].chars().next().unwrap();
        result.push(ch);
        position += ch.len_utf8();
    }
    result
}
