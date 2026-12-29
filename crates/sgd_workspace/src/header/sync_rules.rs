//! Port of `Header/SyncRules.cs`: R32's sync rules (PARITY §4, `MainWindow.Interactions.cs:171-229`) as one pure
//! function, with four corrections:
//! - Inconsistency 1: "Rewrite remote branch…" uses the handler's rule (behind 1–5, ahead 0–5) instead of also
//!   requiring "no resolution needed", which hid it for every diverged branch.
//! - Inconsistency 11: while the remotes of a newly opened repository are unknown the verb is `SyncVerb::Pending`
//!   rather than a brief "Add remote…".
//! - Inconsistency 21: with no remote, Push/Publish points to "Add remote…" rather than to a terminal.
//! - Correction 4: a branch level with its upstream shows Fetch, not Pull ("Fetch & pull" in R32), next to a commits
//!   card that says it is up to date; Pull stays in the menu.
//!
//! The menu always lists Fetch, Pull, Push and Rewrite; an item that does not apply is disabled with the reason.

use sgd_core::{
    CHERRY_PICK_IN_PROGRESS, MAXIMUM_REWRITE_DIVERGENCE, MERGE_IN_PROGRESS, RepositoryStatus, is_small_remote_rewrite,
};

use super::sync_card_rules::{SyncCardKind, SyncCardRules};

/// What the primary segment of the sync button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncVerb {
    /// Nothing is open: the sync button is hidden.
    None,
    /// The remotes of a newly opened repository are still being read: neutral and disabled, never a wrong verb.
    Pending,
    Fetch,
    Pull,
    Push,
    Publish,
    /// Files are in conflict, or a cherry-pick has stopped: the Changes view, at the first file in conflict.
    Resolve,
    /// Another operation (a rebase, say) is in progress and no file is in conflict: it goes on in a terminal.
    Continue,
    /// The branch and its upstream each have commits the other lacks.
    Diverged,
    /// A merge is in progress and no file is in conflict: the commit finishes it.
    Commit,
    /// No remote: "Add remote…".
    Configure,
}

/// The sync button and menu for one status: verb, counts, tooltips and which menu items apply (and why not), what its
/// commits card shows (`card`) and the button's accessible summary of it (`summary`). C#: `SyncState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    pub verb: SyncVerb,
    pub label: String,
    pub icon: &'static str,
    pub counts: String,
    pub tooltip: String,
    pub fetch_blocked: Option<String>,
    pub pull_blocked: Option<String>,
    pub push_blocked: Option<String>,
    pub rewrite_blocked: Option<String>,
    pub push_publishes: bool,
    pub fetch_description: String,
    pub card: SyncCardKind,
    pub summary: String,
    pub is_worktree: bool,
}

impl SyncState {
    pub fn can_fetch(&self) -> bool {
        self.fetch_blocked.is_none()
    }

    pub fn can_pull(&self) -> bool {
        self.pull_blocked.is_none()
    }

    pub fn can_push(&self) -> bool {
        self.push_blocked.is_none()
    }

    pub fn can_rewrite(&self) -> bool {
        self.rewrite_blocked.is_none()
    }

    pub fn is_visible(&self) -> bool {
        self.verb != SyncVerb::None
    }

    pub fn is_actionable(&self) -> bool {
        !matches!(self.verb, SyncVerb::None | SyncVerb::Pending)
    }

    /// C#: `SyncState.Hidden`.
    pub fn hidden() -> SyncState {
        let open = || Some("Open a repository first".to_string());
        SyncState {
            verb: SyncVerb::None,
            label: String::new(),
            icon: "IconFetch",
            counts: String::new(),
            tooltip: String::new(),
            fetch_blocked: open(),
            pull_blocked: open(),
            push_blocked: open(),
            rewrite_blocked: open(),
            push_publishes: false,
            fetch_description: SyncRules::FETCH_DEFAULT.to_string(),
            card: SyncCardKind::Hidden,
            summary: String::new(),
            is_worktree: true,
        }
    }
}

/// C#: `SyncRules`.
pub struct SyncRules;

impl SyncRules {
    pub const READING_REMOTES: &'static str = "Reading remotes…";

    /// The Fetch description before the remotes are known.
    pub const FETCH_DEFAULT: &'static str = "Fetch from the branch's remote";

    /// The remote a plain `git fetch` contacts for this checkout, by Git's own rule (Core's fetch uses the same):
    /// the current branch's remote (read from its upstream, the longest remote name it starts with), else the only
    /// remote, else `origin` when there is one. `None` when none of these applies.
    pub fn fetch_remote(status: &RepositoryStatus, remotes: &[String]) -> Option<String> {
        if status.branch.is_some()
            && let Some(upstream) = &status.upstream
            && let Some(tracked) = longest_remote(upstream, remotes)
        {
            return Some(tracked);
        }
        match remotes {
            [only] => Some(only.clone()),
            _ if remotes.iter().any(|remote| remote == "origin") => Some("origin".into()),
            _ => None,
        }
    }

    /// `status`: the open checkout's status, or `None` when nothing is open. `is_worktree`: the checkout has a working
    /// tree (not a bare repository). `remotes`: the repository's remotes, or `None` while they are being read.
    pub fn compute(status: Option<&RepositoryStatus>, is_worktree: bool, remotes: Option<&[String]>) -> SyncState {
        let Some(status) = status else { return SyncState::hidden() };

        let known = remotes.is_some();
        let has_remote = remotes.is_some_and(|remotes| !remotes.is_empty());
        let can_pull = has_remote && is_worktree && status.upstream.is_some() && status.operation.is_none();
        let can_push = can_pull && status.ahead > 0 && status.behind == 0;
        let diverged = status.ahead > 0 && status.behind > 0;

        // Pull only when the upstream has commits this branch lacks; a branch level with its upstream (at the last
        // fetch) offers Fetch, which is what can bring something new (correction 4).
        let operation = status.operation.as_deref().filter(|_| is_worktree);
        let verb = if operation == Some(CHERRY_PICK_IN_PROGRESS) || operation.is_some() && status.may_have_conflicts() {
            SyncVerb::Resolve
        } else if operation == Some(MERGE_IN_PROGRESS) {
            SyncVerb::Commit
        } else if operation.is_some() {
            SyncVerb::Continue
        } else if is_worktree && diverged {
            SyncVerb::Diverged
        } else if !known {
            SyncVerb::Pending
        } else if !has_remote {
            SyncVerb::Configure
        } else if can_push {
            SyncVerb::Push
        } else if can_pull && status.behind > 0 {
            SyncVerb::Pull
        } else if is_worktree && status.branch.is_some() && status.head.is_some() && status.upstream.is_none() {
            SyncVerb::Publish
        } else {
            SyncVerb::Fetch
        };

        let counts = if status.operation.is_some() {
            String::new()
        } else if status.ahead > 0 && status.behind > 0 {
            format!("↑{} ↓{}", n0(status.ahead), n0(status.behind))
        } else if status.ahead > 0 {
            format!("↑{}", n0(status.ahead))
        } else if status.behind > 0 {
            format!("↓{}", n0(status.behind))
        } else {
            String::new()
        };

        // One fetch from the remote Git contacts for this branch (R32 ran the same "git fetch"): the text names it.
        let fetch_description = match remotes.filter(|remotes| !remotes.is_empty()) {
            Some(remotes) => match Self::fetch_remote(status, remotes) {
                Some(remote) => format!("Fetch from {remote}"),
                None => Self::FETCH_DEFAULT.to_string(),
            },
            None => Self::FETCH_DEFAULT.to_string(),
        };
        let upstream = status.upstream.clone().unwrap_or_default();
        let (label, icon, action) = match verb {
            SyncVerb::Pending => ("Sync".to_string(), "IconFetch", Self::READING_REMOTES.to_string()),
            SyncVerb::Fetch => ("Fetch".to_string(), "IconFetch", fetch_description.clone()),
            SyncVerb::Pull => ("Pull".to_string(), "IconPull", "Fetch and fast-forward this branch".to_string()),
            SyncVerb::Push => {
                ("Push".to_string(), "IconPush", format!("Push {} to {upstream}", plural(status.ahead, "commit")))
            }
            SyncVerb::Publish => (
                "Publish".to_string(),
                "IconPublish",
                format!("Publish {} to a remote and track it", status.branch.clone().unwrap_or_default()),
            ),
            SyncVerb::Resolve | SyncVerb::Continue => (
                "Resolve".to_string(),
                if verb == SyncVerb::Resolve { "IconWarning" } else { "IconTerminal" },
                operation_line(operation.unwrap_or_default(), status.may_have_conflicts()),
            ),
            SyncVerb::Diverged => (
                "Resolve".to_string(),
                "IconTerminal",
                format!("This branch and {upstream} have diverged. Resolve it in a terminal"),
            ),
            SyncVerb::Commit => ("Commit".to_string(), "IconCheck", operation_line(MERGE_IN_PROGRESS, false)),
            SyncVerb::Configure => {
                ("Add remote…".to_string(), "IconGlobe", "Add a remote to publish this repository".to_string())
            }
            SyncVerb::None => (String::new(), "IconFetch", String::new()),
        };

        let line = state_line(status, is_worktree, has_remote, known);
        let tooltip = if line.is_empty() { action } else { format!("{action}\n{line}") };

        let operation_text = |status: &RepositoryStatus| status.operation.clone().unwrap_or_default();
        let fetch_blocked = if !known {
            Some(Self::READING_REMOTES.to_string())
        } else if !has_remote {
            Some("Add a remote first".to_string())
        } else {
            None
        };

        let pull_blocked = if !known {
            Some(Self::READING_REMOTES.to_string())
        } else if !is_worktree {
            Some("A bare repository has no branch to pull into".to_string())
        } else if !has_remote {
            Some("Add a remote first".to_string())
        } else if status.branch.is_none() {
            Some("Switch to a branch to pull".to_string())
        } else if status.upstream.is_none() {
            Some("This branch has no upstream. Publish it first".to_string())
        } else if status.operation.is_some() {
            Some(format!("{}. Finish it first", operation_text(status)))
        } else if diverged {
            Some(format!("This branch and {upstream} have diverged, so it cannot be fast-forwarded"))
        } else {
            None
        };

        let publishes = status.upstream.is_none();
        let push_blocked = if !known {
            Some(Self::READING_REMOTES.to_string())
        } else if !is_worktree {
            Some("A bare repository has no branch to push".to_string())
        } else if !has_remote {
            Some("Add a remote first".to_string())
        } else if status.branch.is_none() {
            Some("Switch to a branch to push".to_string())
        } else if status.head.is_none() {
            Some("This branch has no commits yet".to_string())
        } else if status.operation.is_some() {
            Some(format!("{}. Finish it first", operation_text(status)))
        } else if publishes {
            None
        } else if status.behind > 0 {
            Some(format!("{upstream} has commits this branch does not have. Pull first"))
        } else if status.ahead == 0 {
            Some(format!("Nothing to push: this branch matches {upstream} at last fetch"))
        } else {
            None
        };

        let card = SyncCardRules::kind_of(verb, Some(status));
        let summary = SyncCardRules::summary(card, verb, Some(status), &tooltip, is_worktree);
        SyncState {
            verb,
            label,
            icon,
            counts,
            tooltip,
            fetch_blocked,
            pull_blocked,
            push_blocked,
            rewrite_blocked: Self::rewrite_blocked_reason(status, is_worktree, has_remote, known),
            push_publishes: publishes,
            fetch_description,
            card,
            summary,
            is_worktree,
        }
    }

    /// "Rewrite remote branch…" applies to a checkout on a branch with a HEAD, tracking a remote branch, with no
    /// operation in progress, behind its upstream by 1–5 commits and ahead by at most 5 (Core's
    /// `is_small_remote_rewrite`). `None` when it applies.
    pub fn rewrite_blocked_reason(
        status: &RepositoryStatus,
        is_worktree: bool,
        has_remote: bool,
        remotes_known: bool,
    ) -> Option<String> {
        if !remotes_known {
            return Some(Self::READING_REMOTES.to_string());
        }
        if !is_worktree || !has_remote || status.branch.is_none() || status.head.is_none() || status.upstream.is_none()
        {
            return Some("Available on a branch that tracks a remote branch".to_string());
        }
        if let Some(operation) = &status.operation {
            return Some(format!("{operation}. Finish it first"));
        }
        if status.behind == 0 {
            return Some("The remote branch has nothing this branch lacks: push instead".to_string());
        }
        if !is_small_remote_rewrite(status.ahead as i64, status.behind as i64) {
            return Some(format!(
                "Available when the branches differ by at most {MAXIMUM_REWRITE_DIVERGENCE} commits on each side"
            ));
        }
        None
    }

    pub fn can_rewrite(status: &RepositoryStatus, is_worktree: bool, has_remote: bool) -> bool {
        Self::rewrite_blocked_reason(status, is_worktree, has_remote, true).is_none()
    }
}

/// The second tooltip line: where the branch stands (R32's counts text and tooltip).
fn state_line(status: &RepositoryStatus, is_worktree: bool, has_remote: bool, known: bool) -> String {
    if status.operation.is_some() {
        "Operation in progress".to_string()
    } else if let Some(upstream) = &status.upstream {
        format!("{} ahead · {} behind {upstream} at last fetch", n0(status.ahead), n0(status.behind))
    } else if status.branch.is_some() {
        if !known {
            String::new()
        } else if has_remote {
            "No upstream".to_string()
        } else {
            "Local only".to_string()
        }
    } else if is_worktree {
        "Detached HEAD".to_string()
    } else {
        "Bare repository".to_string()
    }
}

/// The remote an upstream such as "origin/main" belongs to: the longest known remote name that prefixes it.
pub(crate) fn longest_remote(upstream: &str, remotes: &[String]) -> Option<String> {
    remotes
        .iter()
        .filter(|remote| upstream.starts_with(&format!("{remote}/")))
        .max_by_key(|remote| remote.len())
        .cloned()
}

fn plural(count: u32, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{} {noun}s", n0(count)) }
}

/// C#'s `N0` in the invariant culture: "12,345".
pub(crate) fn n0(value: impl Into<i64>) -> String {
    let value: i64 = value.into();
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(character);
    }
    out
}

/// What a person is told to do about an operation in progress. A merge is finished with Commit and a cherry-pick in
/// its band, both in the app; the others are not. `conflicted`: `RepositoryStatus::may_have_conflicts`.
pub(crate) fn operation_line(operation: &str, conflicted: bool) -> String {
    match operation {
        MERGE_IN_PROGRESS if conflicted => format!("{operation}. Resolve, then commit"),
        MERGE_IN_PROGRESS => format!("{operation}. Commit to finish the merge"),
        CHERRY_PICK_IN_PROGRESS => format!("{operation}. Continue or abort it below the header"),
        _ if conflicted => format!("{operation}. Resolve the conflicts, then continue in a terminal"),
        _ => format!("{operation}. Continue in a terminal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn n0_groups_thousands() {
        assert_eq!(n0(0), "0");
        assert_eq!(n0(999), "999");
        assert_eq!(n0(1234), "1,234");
        assert_eq!(n0(1_234_567u32), "1,234,567");
    }
}
