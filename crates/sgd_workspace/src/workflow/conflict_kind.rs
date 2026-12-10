//! Port of `Workflow/ConflictKind.cs`.
//!
//! One of Git's unmerged states (the XY of `git status`), in the app's words: "here" is this checkout's side (HEAD,
//! "ours"), "the other side" is the commit being merged, rebased or picked ("theirs"). The comparison of a conflicted
//! file shows HEAD on the left and the working file on the right, as `git diff HEAD -- path` does, so conflict
//! markers read as added lines; `empty_text` is what it says when the two have no textual difference.

/// C#: `ConflictKind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictKind {
    pub description: String,
    pub empty_text: String,
}

const RESOLVE: &str = "Resolve the conflict, then stage the result.";

impl ConflictKind {
    fn new(description: &str, empty_text: String) -> Self {
        Self { description: description.to_string(), empty_text }
    }

    /// "Conflict · both modified": the comparison header's tag, the row's tooltip and status word.
    pub fn label(&self) -> String {
        format!("Conflict · {}", self.description)
    }

    /// The kind for Git's unmerged XY codes (UU, AA, UD, DU, AU, UA, DD).
    pub fn for_codes(index: char, worktree: char) -> ConflictKind {
        match (index, worktree) {
            ('U', 'U') => {
                Self::new("both modified", format!("Both modified. The working file matches this side. {RESOLVE}"))
            }
            ('A', 'A') => {
                Self::new("added by both", format!("Added by both. The working file matches this side. {RESOLVE}"))
            }
            ('U', 'D') => Self::new(
                "deleted on the other side",
                format!("Deleted on the other side. This checkout still has the file. {RESOLVE}"),
            ),
            ('D', 'U') => Self::new("deleted here", format!("Deleted here and changed on the other side. {RESOLVE}")),
            ('A', 'U') => Self::new("added here", format!("Added here. The working file matches this side. {RESOLVE}")),
            ('U', 'A') => Self::new("added on the other side", format!("Added on the other side. {RESOLVE}")),
            ('D', 'D') => Self::new(
                "deleted on both sides",
                "Deleted on both sides. Stage the deletion to resolve the conflict.".to_string(),
            ),
            _ => Self::new("unmerged", format!("This file has a conflict. {RESOLVE}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: ConflictComparisonGitTests uses `ConflictKind.For('U', 'D').EmptyText`; the rest pins the wording.
    #[test]
    fn each_unmerged_state_has_its_words() {
        let kind = ConflictKind::for_codes('U', 'D');
        assert_eq!(kind.label(), "Conflict · deleted on the other side");
        assert_eq!(
            kind.empty_text,
            "Deleted on the other side. This checkout still has the file. Resolve the conflict, then stage the result."
        );
        assert_eq!(ConflictKind::for_codes('U', 'U').description, "both modified");
        assert_eq!(ConflictKind::for_codes('A', 'A').description, "added by both");
        assert_eq!(ConflictKind::for_codes('D', 'U').description, "deleted here");
        assert_eq!(ConflictKind::for_codes('A', 'U').description, "added here");
        assert_eq!(ConflictKind::for_codes('U', 'A').description, "added on the other side");
        assert_eq!(
            ConflictKind::for_codes('D', 'D').empty_text,
            "Deleted on both sides. Stage the deletion to resolve the conflict."
        );
        assert_eq!(ConflictKind::for_codes('M', 'M').description, "unmerged");
    }
}
