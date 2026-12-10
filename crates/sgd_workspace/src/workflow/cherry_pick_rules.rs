//! Port of `Workflow/CherryPickRules.cs`.
//!
//! The commits a cherry-pick applies (oldest first, whatever the click order), the selected ones it leaves out because
//! the target already has them (the same commit, or the same change by patch ID), where they come from, the branch they
//! go to and the HEAD it expects.

use std::collections::HashSet;

use sgd_core::{Commit, RepositoryStatus};

use super::history_rules::Eligibility;

/// Commits of a tip that HEAD lacks (C#: `MissingCommits` in `GitRepository.CherryPick.cs`).
///
/// Defined here until sgd_core ports `list_missing_commits`; then this type is replaced by sgd_core's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingCommits {
    pub head: String,
    pub tip: String,
    /// Object ids, lowercase (C# keeps them in a case-insensitive set).
    pub missing: HashSet<String>,
    /// False when the list stopped at its limit: commits not in `missing` are then unknown.
    pub complete: bool,
}

impl MissingCommits {
    pub fn contains(&self, id: &str) -> bool {
        self.missing.contains(&id.to_lowercase())
    }
}

/// C#: `CherryPickPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CherryPickPlan {
    pub oldest_first: Vec<Commit>,
    pub already_there: Vec<Commit>,
    pub source: String,
    pub target: String,
    pub expected_head: String,
}

impl CherryPickPlan {
    pub fn ids(&self) -> Vec<String> {
        self.oldest_first.iter().map(|commit| commit.id.clone()).collect()
    }

    pub fn has_merge(&self) -> bool {
        self.oldest_first.iter().any(|commit| commit.parents.len() > 1)
    }

    /// "2 commits", "1 commit".
    pub fn count_text(&self) -> String {
        CherryPickRules::commits(self.oldest_first.len())
    }
}

/// Whether the selected History commits can be cherry-picked to the checked-out branch, and the plan if so.
/// C#: `CherryPickRules`.
pub struct CherryPickRules;

impl CherryPickRules {
    pub const DESCRIPTION: &'static str = "Apply the selected commits to the checked-out branch as new commits";

    /// "1 commit", "2 commits", "1,234 commits" (C#: `{count:N0}`).
    pub fn commits(count: usize) -> String {
        if count == 1 {
            return "1 commit".to_string();
        }
        let digits = count.to_string();
        let mut grouped = String::new();
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        format!("{grouped} commits")
    }

    /// "Cherry-pick 2 commits to feature/x…" (the menu and the selection bar).
    pub fn label(count: usize, target: &str) -> String {
        format!("Cherry-pick {} to {target}…", Self::commits(count))
    }

    /// The checked-out branch's name, or "detached HEAD".
    pub fn target_of(status: &RepositoryStatus) -> String {
        status.branch.clone().unwrap_or_else(|| "detached HEAD".to_string())
    }

    /// `selected_newest_first` is the selection in History order (newest first); `source` the branch History shows
    /// when it is not the checked-out one (`None` for this checkout's own history); `missing` the commits of the
    /// source the checkout lacks, when known for the current HEAD and source tip.
    pub fn can_cherry_pick(
        selected_newest_first: &[Commit],
        status: &RepositoryStatus,
        is_bare: bool,
        is_writing: bool,
        source: Option<&str>,
        missing: Option<&MissingCommits>,
    ) -> (Eligibility, Option<CherryPickPlan>) {
        if is_bare {
            return (Eligibility::no("Cherry-picking needs a working checkout"), None);
        }
        let Some(source) = source else {
            return (Eligibility::no("Choose another branch in History of… to cherry-pick its commits"), None);
        };
        if selected_newest_first.is_empty() {
            return (Eligibility::no("Select the commits to cherry-pick"), None);
        }
        let Some(head) = status.head.as_deref() else {
            return (Eligibility::no("This checkout has no commits yet"), None);
        };
        if let Some(operation) = status.operation.as_deref().filter(|operation| !operation.is_empty()) {
            return (Eligibility::no(format!("Finish the {} first", operation.to_lowercase())), None);
        }
        if is_writing {
            return (Eligibility::no("Wait for the running Git operation to finish"), None);
        }
        let target = Self::target_of(status);
        // Commits the checkout has (also as an earlier copy) are left out; unknown ones (marks still reading, or past the
        // limit of the read) are picked, and Git stops on one that turns out empty.
        let is_there: Vec<bool> = selected_newest_first
            .iter()
            .map(|commit| missing.is_some_and(|missing| !missing.contains(&commit.id) && missing.complete))
            .collect();
        let there: Vec<&Commit> = selected_newest_first
            .iter()
            .zip(&is_there)
            .filter(|(_, there)| **there)
            .map(|(commit, _)| commit)
            .collect();
        let old_first: Vec<Commit> = selected_newest_first
            .iter()
            .zip(&is_there)
            .rev()
            .filter(|(_, there)| !**there)
            .map(|(commit, _)| commit.clone())
            .collect();
        if old_first.is_empty() {
            return (
                Eligibility::no(if there.len() == 1 {
                    format!("This commit is already on {target}")
                } else {
                    format!("These commits are already on {target}")
                }),
                None,
            );
        }
        let plan = CherryPickPlan {
            oldest_first: old_first,
            already_there: there.into_iter().rev().cloned().collect(),
            source: source.to_string(),
            target: target.clone(),
            expected_head: head.to_string(),
        };
        (Eligibility::yes(format!("Apply {} from {source} to {target} as new commits", plan.count_text())), Some(plan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> String {
        format!("{n:040x}")
    }

    fn commit(n: usize, parents: &[usize]) -> Commit {
        Commit {
            id: id(n),
            parents: parents.iter().map(|p| id(*p)).collect(),
            author: "A".into(),
            date: "2026-01-01T00:00:00Z".into(),
            subject: format!("c{n}"),
        }
    }

    fn status() -> RepositoryStatus {
        RepositoryStatus { head: Some(id(100)), branch: Some("main".into()), ..Default::default() }
    }

    fn missing(ids: &[usize], complete: bool) -> MissingCommits {
        MissingCommits { head: id(100), tip: id(9), missing: ids.iter().map(|n| id(*n)).collect(), complete }
    }

    // The C# cherry-pick rules are exercised through CherryPickGitTests (a harness with real Git); these pin the pure
    // rules themselves.
    #[test]
    fn the_plan_is_oldest_first_and_leaves_out_what_the_target_has() {
        let selected = [commit(5, &[4]), commit(4, &[3]), commit(3, &[2])];
        let (eligibility, plan) = CherryPickRules::can_cherry_pick(
            &selected,
            &status(),
            false,
            false,
            Some("feature/x"),
            Some(&missing(&[5, 3], true)),
        );
        assert!(eligibility.allowed);
        let plan = plan.unwrap();
        assert_eq!(plan.ids(), vec![id(3), id(5)]);
        assert_eq!(plan.already_there.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![id(4)]);
        assert_eq!(
            (plan.source.as_str(), plan.target.as_str(), plan.expected_head.as_str()),
            ("feature/x", "main", id(100).as_str())
        );
        assert_eq!(eligibility.reason, "Apply 2 commits from feature/x to main as new commits");
        assert!(!plan.has_merge());
    }

    #[test]
    fn unknown_commits_are_picked_and_an_incomplete_read_knows_nothing() {
        let selected = [commit(5, &[4]), commit(4, &[3])];
        let (_, unknown) = CherryPickRules::can_cherry_pick(&selected, &status(), false, false, Some("f"), None);
        assert_eq!(unknown.unwrap().oldest_first.len(), 2);
        let (_, incomplete) =
            CherryPickRules::can_cherry_pick(&selected, &status(), false, false, Some("f"), Some(&missing(&[], false)));
        assert_eq!(incomplete.unwrap().oldest_first.len(), 2);
    }

    #[test]
    fn nothing_to_pick_and_the_blocking_states_explain_themselves() {
        let one = [commit(5, &[4])];
        let reason = |selected: &[Commit],
                      st: &RepositoryStatus,
                      bare: bool,
                      writing: bool,
                      source: Option<&str>,
                      m: Option<&MissingCommits>| {
            CherryPickRules::can_cherry_pick(selected, st, bare, writing, source, m).0.reason
        };
        assert_eq!(
            reason(&one, &status(), false, false, Some("f"), Some(&missing(&[], true))),
            "This commit is already on main"
        );
        let two = [commit(5, &[4]), commit(4, &[3])];
        assert_eq!(
            reason(&two, &status(), false, false, Some("f"), Some(&missing(&[], true))),
            "These commits are already on main"
        );
        assert_eq!(reason(&one, &status(), true, false, Some("f"), None), "Cherry-picking needs a working checkout");
        assert_eq!(
            reason(&one, &status(), false, false, None, None),
            "Choose another branch in History of… to cherry-pick its commits"
        );
        assert_eq!(reason(&[], &status(), false, false, Some("f"), None), "Select the commits to cherry-pick");
        let unborn = RepositoryStatus { head: None, ..status() };
        assert_eq!(reason(&one, &unborn, false, false, Some("f"), None), "This checkout has no commits yet");
        let rebasing = RepositoryStatus { operation: Some("Rebase in progress".into()), ..status() };
        assert_eq!(reason(&one, &rebasing, false, false, Some("f"), None), "Finish the rebase in progress first");
        assert_eq!(
            reason(&one, &status(), false, true, Some("f"), None),
            "Wait for the running Git operation to finish"
        );
    }

    #[test]
    fn counts_and_labels_read_as_in_the_menu() {
        assert_eq!(CherryPickRules::commits(1), "1 commit");
        assert_eq!(CherryPickRules::commits(2), "2 commits");
        assert_eq!(CherryPickRules::commits(1234), "1,234 commits");
        assert_eq!(CherryPickRules::label(2, "feature/x"), "Cherry-pick 2 commits to feature/x…");
        let detached = RepositoryStatus { branch: None, ..status() };
        assert_eq!(CherryPickRules::target_of(&detached), "detached HEAD");
    }
}
