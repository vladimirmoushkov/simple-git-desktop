//! Port of `Workflow/HistoryRules.cs`.
//!
//! Undo and squash eligibility, decided here and again by Core when the write runs (Core re-reads HEAD and the branch,
//! so a checkout that moved underneath is rejected there). Pure functions of the loaded commits and the status.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use sgd_core::{Commit, RepositoryStatus};

/// Whether a History action is possible right now, and the sentence the tooltip shows either way.
/// C#: `Eligibility`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eligibility {
    pub allowed: bool,
    pub reason: String,
}

impl Eligibility {
    pub fn yes(description: impl Into<String>) -> Self {
        Self { allowed: true, reason: description.into() }
    }

    pub fn no(reason: impl Into<String>) -> Self {
        Self { allowed: false, reason: reason.into() }
    }
}

/// The commits a squash replaces (oldest first), the tip it expects and the branch it rewrites. C#: `SquashPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SquashPlan {
    pub oldest_first: Vec<Commit>,
    pub expected_head: String,
    pub branch: String,
}

impl SquashPlan {
    pub fn oldest(&self) -> &Commit {
        &self.oldest_first[0]
    }

    pub fn newest(&self) -> &Commit {
        &self.oldest_first[self.oldest_first.len() - 1]
    }

    pub fn ids(&self) -> Vec<String> {
        self.oldest_first.iter().map(|commit| commit.id.clone()).collect()
    }

    /// "a1b2c3d4 … e5f6a7b8 (3 commits) on main".
    pub fn range_text(&self) -> String {
        format!(
            "{} … {} ({} commits) on {}",
            self.oldest().short_id(),
            self.newest().short_id(),
            self.oldest_first.len(),
            self.branch
        )
    }
}

/// C#: `HistoryRules`.
pub struct HistoryRules;

/// `eligibility`, or a no with the reason why the repository offers no such write.
pub(crate) fn offered(eligibility: Eligibility, blocked: Option<String>) -> Eligibility {
    blocked.map_or(eligibility, Eligibility::no)
}

impl HistoryRules {
    pub const UNDO_DESCRIPTION: &'static str = "Undo the latest commit and keep its changes in this checkout";

    /// R32's conditions for editing history: a worktree on a branch with a HEAD, no operation in progress.
    pub fn can_edit_history(status: &RepositoryStatus, is_bare: bool, is_writing: bool) -> Eligibility {
        if is_bare {
            return Eligibility::no("History can't be edited in a bare repository");
        }
        if status.head.is_none() {
            return Eligibility::no("This checkout has no commits");
        }
        if status.branch.is_none() {
            return Eligibility::no("Check out a branch to edit its history (HEAD is detached)");
        }
        if let Some(operation) = status.operation.as_deref().filter(|operation| !operation.is_empty()) {
            return Eligibility::no(format!("Finish the {} in progress first", operation.to_lowercase()));
        }
        if is_writing {
            return Eligibility::no("Wait for the running Git operation to finish");
        }
        Eligibility::yes("")
    }

    /// Undo: exactly one commit selected and it is the current tip of the checked-out branch.
    pub fn can_undo(selected: &[Commit], status: &RepositoryStatus, is_bare: bool, is_writing: bool) -> Eligibility {
        if selected.len() != 1 {
            return Eligibility::no(if selected.is_empty() {
                "Select the latest commit to undo it"
            } else {
                "Undo works on one commit at a time"
            });
        }
        let edit = Self::can_edit_history(status, is_bare, is_writing);
        if !edit.allowed {
            return edit;
        }
        if !same_id(Some(&selected[0].id), status.head.as_deref()) {
            return Eligibility::no("Undo is available for the latest commit on the current branch");
        }
        Eligibility::yes(Self::UNDO_DESCRIPTION)
    }

    /// Squash: two or more non-merge commits that are consecutive on the first-parent chain from the branch tip, with
    /// only non-merge commits between the newest selected commit and the tip (Core replays those after the squash).
    ///
    /// `chain_from_tip` is the first-parent chain from the tip as far as it is loaded, tip first.
    pub fn can_squash(
        selected: &[Commit],
        chain_from_tip: &[Commit],
        status: &RepositoryStatus,
        is_bare: bool,
        is_writing: bool,
    ) -> (Eligibility, Option<SquashPlan>) {
        if selected.len() < 2 {
            return (Eligibility::no("Select two or more consecutive commits to squash them"), None);
        }
        if let Some(merge) = selected.iter().find(|commit| commit.parents.len() > 1) {
            return (
                Eligibility::no(format!("{} is a merge commit; merge commits can't be squashed", merge.short_id())),
                None,
            );
        }
        let edit = Self::can_edit_history(status, is_bare, is_writing);
        if !edit.allowed {
            return (edit, None);
        }
        if chain_from_tip.is_empty() || !same_id(Some(&chain_from_tip[0].id), status.head.as_deref()) {
            return (Eligibility::no("Show the branch's history from its tip to squash (clear the search)"), None);
        }

        let mut positions: HashMap<String, usize> = HashMap::new();
        for (index, commit) in chain_from_tip.iter().enumerate() {
            positions.entry(commit.id.to_lowercase()).or_insert(index);
        }
        let branch = status.branch.as_deref().unwrap_or("");
        let mut indexes: Vec<usize> = Vec::with_capacity(selected.len());
        for commit in selected {
            let Some(position) = positions.get(&commit.id.to_lowercase()) else {
                let reason = if !chain_from_tip[chain_from_tip.len() - 1].parents.is_empty() {
                    // The loaded chain ends before the root: the commit may be further down, on a page not read yet.
                    format!("{} is not among the loaded commits of {branch}'s first-parent history", commit.short_id())
                } else {
                    format!("{} is not on the first-parent history of {branch}", commit.short_id())
                };
                return (Eligibility::no(reason), None);
            };
            indexes.push(*position);
        }
        indexes.sort_unstable();
        for index in 1..indexes.len() {
            if indexes[index] != indexes[index - 1] + 1 {
                return (Eligibility::no("Select consecutive commits to squash them"), None);
            }
        }
        for commit in &chain_from_tip[..indexes[0]] {
            if commit.parents.len() > 1 {
                return (
                    Eligibility::no(format!(
                        "The merge {} between the selection and the tip prevents squashing",
                        commit.short_id()
                    )),
                    None,
                );
            }
        }

        let oldest_first: Vec<Commit> = indexes.iter().rev().map(|index| chain_from_tip[*index].clone()).collect();
        let count = oldest_first.len();
        let plan = SquashPlan {
            oldest_first,
            expected_head: status.head.clone().unwrap_or_default(),
            branch: branch.to_string(),
        };
        (Eligibility::yes(format!("Combine {count} commits into one ({})", plan.range_text())), Some(plan))
    }

    /// The first-parent chain from `tip` through the loaded commits, tip first.
    pub fn first_parent_chain<'a>(tip: &str, loaded: impl IntoIterator<Item = &'a Commit>) -> Vec<Commit> {
        let mut by_id: HashMap<String, &Commit> = HashMap::new();
        for commit in loaded {
            by_id.entry(commit.id.to_lowercase()).or_insert(commit);
        }
        let mut chain: Vec<Commit> = Vec::new();
        let mut next = Some(tip.to_string());
        while let Some(id) = next {
            let Some(commit) = by_id.get(&id.to_lowercase()) else { break };
            chain.push((*commit).clone());
            next = commit.parents.first().cloned();
            if chain.len() > by_id.len() {
                break;
            }
        }
        chain
    }

    /// The unpushed mark: walking the first-parent chain from the tip, the first `ahead` commits are not on the
    /// upstream, stopping after a merge (the merge's side commits are counted in "ahead" but are not on the chain, so
    /// the walk stops rather than mark pushed commits). No upstream: no marks. The ids are lowercase.
    pub fn unpushed(chain_from_tip: &[Commit], status: &RepositoryStatus) -> HashSet<String> {
        let mut result = HashSet::new();
        if status.upstream.is_none() || status.ahead == 0 {
            return result;
        }
        let mut remaining = status.ahead as i64;
        for commit in chain_from_tip {
            let take = remaining > 0;
            remaining -= 1;
            if !take {
                break;
            }
            result.insert(commit.id.to_lowercase());
            if commit.parents.len() > 1 {
                break;
            }
        }
        result
    }

    /// A Git object ID the terminal command accepts (40 or 64 hexadecimal digits).
    pub fn is_full_object_id(id: &str) -> bool {
        (id.len() == 40 || id.len() == 64) && id.chars().all(|c| c.is_ascii_hexdigit())
    }

    /// The selected items in history (list) order, for copying. `key` identifies an item (a commit's id); an item that
    /// is not in `list` goes last. (C# compares items by reference.)
    pub fn in_list_order<T: Clone, K: Hash + Eq>(selected: &[T], list: &[T], key: impl Fn(&T) -> K) -> Vec<T> {
        let mut order: HashMap<K, usize> = HashMap::new();
        for (index, item) in list.iter().enumerate() {
            order.entry(key(item)).or_insert(index);
        }
        let mut items: Vec<T> = selected.to_vec();
        items.sort_by_key(|item| order.get(&key(item)).copied().unwrap_or(usize::MAX));
        items
    }
}

/// Ids compare case-insensitively (`StringComparison.OrdinalIgnoreCase`); two missing ids are equal as in C#'s
/// `string.Equals(null, null)`.
fn same_id(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> String {
        format!("{n:040x}")
    }

    fn commit(n: usize, parents: &[usize], subject: &str) -> Commit {
        Commit {
            id: id(n),
            parents: parents.iter().map(|p| id(*p)).collect(),
            author: "A".into(),
            date: "2026-01-01T00:00:00Z".into(),
            subject: subject.into(),
        }
    }

    /// A linear chain 1 <- 2 <- ... <- count; the tip is `count`, listed first.
    fn linear(count: usize) -> Vec<Commit> {
        (1..=count)
            .rev()
            .map(|n| {
                let parents: Vec<usize> = if n == 1 { vec![] } else { vec![n - 1] };
                commit(n, &parents, &format!("c{n}"))
            })
            .collect()
    }

    fn status(head: Option<usize>) -> RepositoryStatus {
        RepositoryStatus { head: head.map(id), branch: Some("main".into()), ..Default::default() }
    }

    fn ids(commits: &[Commit]) -> Vec<String> {
        commits.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn undo_is_offered_only_for_the_single_selected_tip() {
        let chain = linear(4);
        let st = status(Some(4));
        assert!(HistoryRules::can_undo(&chain[..1], &st, false, false).allowed);
        assert!(HistoryRules::can_undo(&chain[1..2], &st, false, false).reason.contains("latest commit"));
        assert!(!HistoryRules::can_undo(&chain[..2], &st, false, false).allowed);
        let detached = RepositoryStatus { branch: None, ..status(Some(4)) };
        assert!(HistoryRules::can_undo(&chain[..1], &detached, false, false).reason.contains("detached"));
        let rebase = RepositoryStatus { operation: Some("Rebase".into()), ..status(Some(4)) };
        assert!(HistoryRules::can_undo(&chain[..1], &rebase, false, false).reason.contains("rebase"));
        assert!(!HistoryRules::can_undo(&chain[..1], &st, true, false).allowed);
        assert!(HistoryRules::can_undo(&chain[..1], &st, false, true).reason.contains("Wait"));
        // Inconsistency 5: the tooltip no longer promises that the changes are staged.
        assert!(!HistoryRules::can_undo(&chain[..1], &st, false, false).reason.contains("stage"));
    }

    #[test]
    fn squash_needs_consecutive_non_merge_commits_on_the_first_parent_chain_to_the_tip() {
        let chain = linear(6);
        let st = status(Some(6));
        let pick = |indexes: &[usize]| -> Vec<Commit> { indexes.iter().map(|i| chain[*i].clone()).collect() };
        let (ok, plan) = HistoryRules::can_squash(&pick(&[0, 2, 1]), &chain, &st, false, false);
        assert!(ok.allowed);
        let plan = plan.unwrap();
        assert_eq!(plan.ids(), vec![id(4), id(5), id(6)]);
        assert_eq!(plan.expected_head, id(6));
        assert!(plan.range_text().contains("(3 commits) on main"));

        // Below the tip, with later commits replayed by Core (inconsistency 24: the chain to the tip is checked here).
        let (below, below_plan) = HistoryRules::can_squash(&pick(&[2, 3, 4]), &chain, &st, false, false);
        assert!(below.allowed);
        assert_eq!(below_plan.unwrap().ids(), vec![id(2), id(3), id(4)]);

        // The root commit may be the oldest.
        assert!(HistoryRules::can_squash(&pick(&[4, 5]), &chain, &st, false, false).0.allowed);

        let reason = |selected: Vec<Commit>, st: &RepositoryStatus, writing: bool| {
            HistoryRules::can_squash(&selected, &chain, st, false, writing).0.reason
        };
        assert!(reason(pick(&[0, 2]), &st, false).contains("consecutive"));
        assert!(reason(pick(&[0]), &st, false).contains("two or more"));
        let detached = RepositoryStatus { branch: None, ..status(Some(6)) };
        assert!(reason(pick(&[0, 1]), &detached, false).contains("detached"));
        assert!(reason(pick(&[0, 1]), &st, true).contains("Wait"));
    }

    #[test]
    fn squash_rejects_merges_in_the_selection_and_between_the_selection_and_the_tip() {
        // 1 <- 2 <- M(2, x) <- 4 <- 5
        let x = commit(99, &[1], "side");
        let c1 = commit(1, &[], "c1");
        let c2 = commit(2, &[1], "c2");
        let merge = commit(3, &[2, 99], "merge");
        let c4 = commit(4, &[3], "c4");
        let c5 = commit(5, &[4], "c5");
        let loaded = [c5.clone(), c4.clone(), merge.clone(), x.clone(), c2.clone(), c1.clone()];
        let chain = HistoryRules::first_parent_chain(&id(5), &loaded);
        assert_eq!(ids(&chain), vec![id(5), id(4), id(3), id(2), id(1)]);
        let st = status(Some(5));
        let squash = |selected: &[Commit]| HistoryRules::can_squash(selected, &chain, &st, false, false).0;

        assert!(squash(&[merge.clone(), c4.clone()]).reason.contains("merge"));
        assert!(squash(&[c1.clone(), c2.clone()]).reason.contains("between the selection and the tip"));
        assert!(squash(&[c4.clone(), c5.clone()]).allowed);
        // A side-branch commit is not on the first-parent chain.
        assert!(squash(&[x, c1]).reason.contains("first-parent"));
    }

    #[test]
    fn squash_explains_when_the_chain_to_the_tip_is_not_loaded() {
        let all = linear(10);
        let loaded = &all[..4]; // the chain stops before the root: later pages are not read
        let (result, plan) =
            HistoryRules::can_squash(&[all[7].clone(), all[8].clone()], loaded, &status(Some(10)), false, false);
        assert!(!result.allowed);
        assert!(plan.is_none());
        assert!(result.reason.contains("loaded"));
        // Search results without the tip page: the chain does not start at HEAD.
        let (none, _) =
            HistoryRules::can_squash(&[all[0].clone(), all[1].clone()], &[], &status(Some(10)), false, false);
        assert!(none.reason.contains("clear the search"));
    }

    #[test]
    fn unpushed_marks_follow_the_first_parent_chain_and_stop_at_a_merge() {
        let chain = linear(5);
        let sorted = |set: HashSet<String>| {
            let mut v: Vec<String> = set.into_iter().collect();
            v.sort();
            v
        };
        let ahead = |ahead: u32, upstream: Option<&str>| RepositoryStatus {
            upstream: upstream.map(String::from),
            ahead,
            ..status(Some(5))
        };
        assert_eq!(sorted(HistoryRules::unpushed(&chain, &ahead(2, Some("origin/main")))), vec![id(4), id(5)]);
        assert!(HistoryRules::unpushed(&chain, &ahead(3, None)).is_empty());
        let merge = commit(5, &[4, 77], "merge");
        let mut with_merge = vec![merge];
        with_merge.extend(chain.iter().skip(1).cloned());
        // "ahead" counts the merge's side commits too: the walk stops at the merge rather than mark pushed commits.
        assert_eq!(sorted(HistoryRules::unpushed(&with_merge, &ahead(3, Some("origin/main")))), vec![id(5)]);
    }

    #[test]
    fn copy_order_is_history_order_not_selection_order() {
        let list = ["a", "b", "c", "d"].map(String::from).to_vec();
        let selected = ["d", "a", "c"].map(String::from).to_vec();
        assert_eq!(HistoryRules::in_list_order(&selected, &list, |s| s.clone()), vec!["a", "c", "d"]);
        // What is not in the list goes last.
        let selected = ["x", "c", "a"].map(String::from).to_vec();
        assert_eq!(HistoryRules::in_list_order(&selected, &list, |s| s.clone()), vec!["a", "c", "x"]);
    }

    #[test]
    fn terminal_needs_a_full_object_id() {
        assert!(HistoryRules::is_full_object_id(&id(5)));
        assert!(HistoryRules::is_full_object_id(&"a".repeat(64)));
        assert!(!HistoryRules::is_full_object_id("abc123"));
        assert!(!HistoryRules::is_full_object_id(&"g".repeat(40)));
    }

    // C#: HistoryRulesTests.Page_keys_include_the_tip_so_a_moved_tip_misses_and_the_cache_evicts_least_recent
    // (the key is `HistoryPageKey`, the cache `LruCache`).
    #[test]
    fn page_keys_include_the_tip_so_a_moved_tip_misses_and_the_cache_evicts_least_recent() {
        use crate::caching::LruCache;
        use crate::workflow::HistoryPageKey;

        let cache: LruCache<HistoryPageKey, String> = LruCache::new(2);
        let a = HistoryPageKey { repository: "repo".into(), tip: id(1), query: None, only: None, number: 0 };
        let with = |change: &dyn Fn(&mut HistoryPageKey)| {
            let mut key = a.clone();
            change(&mut key);
            key
        };
        cache.set(a.clone(), "page a".into());
        assert!(cache.try_get(&with(&|k| k.tip = id(2))).is_none());
        assert!(cache.try_get(&with(&|k| k.query = Some("fix".into()))).is_none());
        assert!(cache.try_get(&with(&|k| k.number = 1)).is_none());
        cache.set(with(&|k| k.number = 1), "page b".into());
        assert!(cache.try_get(&a).is_some()); // a is now the most recent
        cache.set(with(&|k| k.number = 2), "page c".into());
        assert!(cache.try_get(&a).is_some());
        assert!(cache.try_get(&with(&|k| k.number = 1)).is_none());
    }
}
