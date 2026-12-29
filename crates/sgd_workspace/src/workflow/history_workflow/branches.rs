//! Port of `Workflow/HistoryWorkflow.Branches.cs` (a child module of `history_workflow`, so it works on the
//! workflow's own state).
//!
//! History of another branch: the selector, its tip, the marks for the commits the checked-out branch lacks, and
//! cherry-pick eligibility. The checked-out branch is the default and every refresh re-reads the branch tips.
//!
//! Deviations: `ShowCommits` also switches to the History view in C# (`_owner.SetView`); a GPUI entity cannot reach the
//! controller that is updating it, so `show_commits` only prepares History (pending selection, branch, search) and
//! `select_pending` selects once the rows are there: `CherryPickActions::show_commits` sequences them with the
//! controller's `set_view`. Reads are `Task`s with a generation (docs/RUST.md), not `LatestRequest`s.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{AppContext as _, Context, Task};
use sgd_core::{BranchTip, Cancel, MissingCommits, RepositoryLocation, RepositoryStatus, WriteKind};

use super::{HistoryEvent, HistoryWorkflow};
use crate::dialogs::cancel_off_ui;
use crate::settings::PathKeys;
use crate::workflow::history_rules::offered;
use crate::workflow::{CherryPickPlan, CherryPickRules, CommitItem, Eligibility, WorkspaceSession, display};

/// One entry of History's branch selector ("History of main"): a local or remote-tracking branch and its tip, or the
/// checked-out branch (`is_current`, also a detached HEAD). C#: `HistoryBranch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryBranch {
    pub name: String,
    pub reference: Option<String>,
    pub tip: String,
    pub is_remote: bool,
    pub is_current: bool,
}

impl HistoryBranch {
    /// The muted words beside the name in the list.
    pub fn caption(&self) -> &'static str {
        if self.is_current {
            "checked out here"
        } else if self.is_remote {
            "remote"
        } else {
            ""
        }
    }

    pub fn has_caption(&self) -> bool {
        !self.caption().is_empty()
    }

    pub fn accessible_name(&self) -> String {
        if self.has_caption() { format!("{}, {}", self.name, self.caption()) } else { self.name.clone() }
    }
}

/// The state `HistoryWorkflow.Branches.cs` adds to the workflow.
pub(super) struct BranchState {
    branches: Vec<HistoryBranch>,
    shown: Option<HistoryBranch>,
    missing: Option<MissingCommits>,
    missing_requested: Option<(Option<String>, String)>,
    cherry_pick: Eligibility,
    cherry_pick_plan: Option<CherryPickPlan>,
    /// Lowercase IDs of commits to select once their rows are read (the commits a cherry-pick made).
    pending_selection: Option<HashSet<String>>,
    /// The session and the references the branch list was read for: a tab switch keeps the session, and a refresh that
    /// moved no reference and not HEAD starts no Git process for it.
    session: Option<Rc<WorkspaceSession>>,
    stamp: Option<(i64, i64)>,
    read_task: Option<Task<()>>,
    read_generation: u64,
    missing_task: Option<Task<()>>,
    missing_generation: u64,
    missing_cancel: Option<Cancel>,
}

impl BranchState {
    pub(super) fn new() -> Self {
        BranchState {
            branches: Vec::new(),
            shown: None,
            missing: None,
            missing_requested: None,
            cherry_pick: Eligibility::no("Open a repository first"),
            cherry_pick_plan: None,
            pending_selection: None,
            session: None,
            stamp: None,
            read_task: None,
            read_generation: 0,
            missing_task: None,
            missing_generation: 0,
            missing_cancel: None,
        }
    }
}

impl HistoryWorkflow {
    /// The selector's entries: the checked-out branch first, then local and remote-tracking branches.
    pub fn branches(&self) -> &[HistoryBranch] {
        &self.branches.branches
    }

    /// The branch whose history is shown: the checked-out one unless the selector chose another.
    pub fn shown_branch(&self) -> Option<&HistoryBranch> {
        self.branches.shown.as_ref().or_else(|| self.branches.branches.iter().find(|branch| branch.is_current))
    }

    /// History shows a branch that is not checked out here (its commits can be cherry-picked).
    pub fn is_other_branch(&self) -> bool {
        self.branches.shown.is_some()
    }

    /// "not checked out here" beside the selector, or "remote-tracking branch".
    pub fn other_branch_note(&self) -> &'static str {
        match &self.branches.shown {
            None => "",
            Some(shown) if shown.is_remote => "remote-tracking branch",
            Some(_) => "not checked out here",
        }
    }

    /// The checked-out branch while it has no commit: History has no branches to list then.
    pub fn unborn_branch(&self) -> Option<&str> {
        let session = self.session.as_ref()?;
        session.status.head.is_none().then_some(session.status.branch.as_deref()).flatten()
    }

    /// Whether another branch is shown and it has commits that the checked-out one lacks, which the list marks.
    pub fn has_marks(&self) -> bool {
        let known = self.session.as_ref().and_then(|session| self.known_missing(session));
        known.is_some_and(|known| !known.missing.is_empty())
    }

    /// The line under the search while another branch is shown: "marks commits that feature/x does not have".
    pub fn marks_note(&self) -> String {
        match (&self.branches.shown, &self.session) {
            (Some(_), Some(session)) => {
                format!("marks commits that {} does not have", CherryPickRules::target_of(&session.status))
            }
            _ => String::new(),
        }
    }

    pub fn cherry_pick(&self) -> &Eligibility {
        &self.branches.cherry_pick
    }

    pub fn cherry_pick_plan(&self) -> Option<&CherryPickPlan> {
        self.branches.cherry_pick_plan.as_ref()
    }

    /// "Cherry-pick 2 commits to feature/x…": the commits it applies, or the selection while none qualify.
    pub fn cherry_pick_label(&self) -> String {
        let Some(session) = &self.session else { return "Cherry-pick…".to_string() };
        if let Some(plan) = &self.branches.cherry_pick_plan {
            CherryPickRules::label(plan.oldest_first.len(), &plan.target)
        } else if !self.selected_commits.is_empty() && self.is_other_branch() {
            CherryPickRules::label(self.selected_commits.len(), &CherryPickRules::target_of(&session.status))
        } else {
            format!("Cherry-pick to {}…", CherryPickRules::target_of(&session.status))
        }
    }

    /// The selection bar's shorter text: "Cherry-pick 2 commits…" (its tooltip names the branch).
    pub fn cherry_pick_short_label(&self) -> String {
        let count =
            self.branches.cherry_pick_plan.as_ref().map_or(self.selected_commits.len(), |plan| plan.oldest_first.len());
        format!("Cherry-pick {}…", CherryPickRules::commits(count))
    }

    pub(super) fn tip_of(&self, session: &WorkspaceSession) -> Option<String> {
        self.branches.shown.as_ref().map(|shown| shown.tip.clone()).or_else(|| session.status.head.clone())
    }

    pub(super) fn shown_branch_name(&self, session: &WorkspaceSession) -> Option<String> {
        let current = || self.branches.branches.iter().find(|branch| branch.is_current && branch.reference.is_some());
        self.branches
            .shown
            .as_ref()
            .map(|shown| shown.name.clone())
            .or_else(|| session.status.branch.clone())
            .or_else(|| current().map(|branch| branch.name.clone()))
    }

    /// Shows the history of `branch` (the checked-out entry returns to this checkout's history).
    pub fn select_branch(&mut self, branch: &HistoryBranch, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let next = (!branch.is_current).then(|| branch.clone());
        if next.as_ref().map(|next| (&next.reference, &next.tip))
            == self.branches.shown.as_ref().map(|shown| (&shown.reference, &shown.tip))
        {
            return;
        }
        self.show_branch(&session, next, cx);
    }

    /// Makes `branch` the shown one (None: the checkout's own), without reading it: the caller reads.
    pub(super) fn set_shown_branch(&mut self, branch: Option<&HistoryBranch>, cx: &mut Context<Self>) {
        let next = branch.filter(|branch| !branch.is_current).cloned();
        if next != self.branches.shown {
            self.forget_marks(cx);
            self.branches.shown = next;
        }
    }

    fn forget_marks(&mut self, cx: &mut Context<Self>) {
        self.branches.missing = None;
        self.branches.missing_requested = None;
        self.cancel_missing(cx);
    }

    fn show_branch(&mut self, session: &Rc<WorkspaceSession>, next: Option<HistoryBranch>, cx: &mut Context<Self>) {
        self.branches.shown = next;
        self.forget_marks(cx);
        // A search, the page and the paging belong to the branch that was shown.
        self.search_text.clear();
        self.active_query = None;
        self.search_cancelled = false;
        self.page_number = 0;
        cx.notify();
        if let Some(tip) = self.tip_of(session) {
            self.read(session.clone(), tip, None, 0, true, cx);
        }
        self.refresh_eligibility(cx);
    }

    /// Back to nothing at all: a different checkout was opened.
    pub(super) fn reset_branch(&mut self, cx: &mut Context<Self>) {
        self.branches.read_task = None;
        self.branches.read_generation += 1;
        self.cancel_missing(cx);
        self.branches.session = None;
        self.branches.stamp = None;
        self.branches.branches.clear();
        self.branches.shown = None;
        self.branches.missing = None;
        self.branches.missing_requested = None;
        self.branches.pending_selection = None;
        cx.notify();
    }

    fn cancel_missing(&mut self, cx: &mut Context<Self>) {
        self.branches.missing_task = None;
        self.branches.missing_generation += 1;
        if let Some(cancel) = self.branches.missing_cancel.take() {
            cancel_off_ui(cancel, cx);
        }
    }

    /// Reads the branch tips behind the page (one `for-each-ref`), once per session (a refresh makes a new one) and
    /// only when HEAD or a reference changed since the last read (file stamps, read on a worker). A shown branch that
    /// moved is read again.
    pub(super) fn read_branches(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        if self.branches.session.as_ref().is_some_and(|read| Rc::ptr_eq(read, session)) {
            return;
        }
        self.branches.session = Some(session.clone());
        let known = if self.branches.branches.is_empty() { None } else { self.branches.stamp };
        self.branches.read_generation += 1;
        let generation = self.branches.read_generation;
        let (git, location) = (session.git.clone(), session.location.clone());
        let session = session.clone();
        self.branches.read_task = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    let stamp = git.read_repository_stamp(&location);
                    let stamp = (stamp.head, stamp.references);
                    if Some(stamp) == known {
                        return anyhow::Ok(None);
                    }
                    let tips = git.list_branch_tips(&location)?;
                    Ok(Some((stamp, tips)))
                }))
                .await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.branches.read_generation
                    || !this.session.as_ref().is_some_and(|current| Rc::ptr_eq(current, &session))
                {
                    return;
                }
                match read {
                    Ok(None) => {}
                    Ok(Some((stamp, tips))) => {
                        this.branches.stamp = Some(stamp);
                        this.apply_branches(&session, tips, cx);
                    }
                    // The selector keeps the entries it has; the next refresh reads again.
                    Err(_) => {
                        if this.branches.session.as_ref().is_some_and(|read| Rc::ptr_eq(read, &session)) {
                            this.branches.session = None;
                        }
                    }
                }
            })
            .ok();
        }));
    }

    fn apply_branches(&mut self, session: &Rc<WorkspaceSession>, tips: Vec<BranchTip>, cx: &mut Context<Self>) {
        let ordered = branch_list(&session.status, &session.location, tips);
        if ordered != self.branches.branches {
            self.branches.branches = ordered.clone();
            // (a bare repository's status names no branch: the summary learns it here)
            if session.location.is_bare
                && let Some(page) = self.page.clone()
            {
                self.update_summary(session, &page);
            }
            cx.notify();
        }
        if let Some(shown) = self.branches.shown.clone() {
            let found = ordered.iter().find(|item| item.reference == shown.reference).cloned();
            match found {
                // Gone, or now the checked-out branch: back to this checkout's history. Moved: read it from its new tip.
                None => self.show_branch(session, None, cx),
                Some(found) if found.is_current => self.show_branch(session, None, cx),
                Some(found) if found.tip != shown.tip => self.show_branch(session, Some(found), cx),
                Some(found) => self.branches.shown = Some(found),
            }
        }
        cx.emit(HistoryEvent::BranchesApplied);
        cx.notify();
    }

    fn known_missing(&self, session: &WorkspaceSession) -> Option<&MissingCommits> {
        let shown = self.branches.shown.as_ref()?;
        let missing = self.branches.missing.as_ref()?;
        let head = session.status.head.as_deref().unwrap_or("");
        (missing.head == head && missing.tip == shown.tip).then_some(missing)
    }

    /// ● on the commits the checked-out branch lacks; a muted row for those it has. No marks while unknown. Returns
    /// whether a row changed.
    pub(super) fn apply_missing_marks(&self, session: &WorkspaceSession) -> bool {
        let known = self.known_missing(session);
        let mut changed = false;
        for item in self.commits.iter() {
            let is_missing = known.is_some_and(|known| known.contains(&item.commit.id));
            changed |= item.set_missing(is_missing);
            changed |= item.set_present(known.is_some_and(|known| known.complete) && !is_missing);
        }
        changed
    }

    pub(super) fn request_missing(&mut self, session: &Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let tip = if self.is_other_branch() { self.tip_of(session) } else { None };
        let Some(tip) = tip else {
            self.cancel_missing(cx);
            self.branches.missing_requested = None;
            return;
        };
        let head = session.status.head.clone();
        if self.known_missing(session).is_some()
            || self.branches.missing_requested.as_ref() == Some(&(head.clone(), tip.clone()))
        {
            return;
        }
        self.cancel_missing(cx);
        self.branches.missing_requested = Some((head.clone(), tip.clone()));
        let generation = self.branches.missing_generation;
        let cancel = Cancel::new();
        self.branches.missing_cancel = Some(cancel.clone());
        let (git, location) = (session.git.clone(), session.location.clone());
        self.branches.missing_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(crate::threading::guarded_read(async move {
                    git.list_missing_commits(&location, head.as_deref(), &tip, &cancel)
                }))
                .await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.branches.missing_generation {
                    return;
                }
                this.branches.missing_requested = None;
                this.branches.missing_cancel = None;
                // A failed or cancelled read leaves the marks unknown; the next refresh asks again.
                let Ok(result) = result else { return };
                this.branches.missing = Some(result);
                if let Some(current) = this.session.clone() {
                    if this.apply_missing_marks(&current) {
                        cx.notify();
                    }
                    this.refresh_eligibility(cx);
                }
                cx.emit(HistoryEvent::MissingApplied);
            })
            .ok();
        }));
    }

    pub(super) fn refresh_cherry_pick(
        &mut self,
        session: &WorkspaceSession,
        bare: bool,
        writing: bool,
        cx: &mut Context<Self>,
    ) {
        let selected: Vec<_> = self.selected_in_list_order().iter().map(|item| item.commit.clone()).collect();
        let source = self.branches.shown.as_ref().map(|shown| shown.name.clone());
        let (eligibility, plan) = CherryPickRules::can_cherry_pick(
            &selected,
            &session.status,
            bare,
            writing,
            source.as_deref(),
            self.known_missing(session),
        );
        let eligibility = offered(eligibility, session.write_blocked(WriteKind::CherryPick));
        let plan = plan.filter(|_| eligibility.allowed);
        self.set_cherry_pick(eligibility, plan, cx);
    }

    pub(super) fn set_cherry_pick(
        &mut self,
        eligibility: Eligibility,
        plan: Option<CherryPickPlan>,
        cx: &mut Context<Self>,
    ) {
        if self.branches.cherry_pick != eligibility || self.branches.cherry_pick_plan != plan {
            self.branches.cherry_pick = eligibility;
            self.branches.cherry_pick_plan = plan;
            cx.notify();
        }
    }

    /// Prepares History to show this checkout's own history with `ids` selected once their rows are read (the commits
    /// a cherry-pick made): the branch and the search go back to the checkout's own. The caller then shows the History
    /// view (`WorkspaceController::set_view`, or `enter` when it is showing) and calls `select_pending`.
    pub fn show_commits(&mut self, ids: &[String], cx: &mut Context<Self>) -> bool {
        let Some(session) = self.session.clone() else { return false };
        if ids.is_empty() {
            return false;
        }
        self.branches.pending_selection = Some(ids.iter().map(|id| id.to_lowercase()).collect());
        // (the commits may not be among one file's)
        let narrowed = self.only.take().is_some();
        if self.is_other_branch() {
            self.show_branch(&session, None, cx);
        } else {
            let searched = self.active_query.is_some() || self.search_cancelled || self.is_searching;
            if self.active_query.is_some() || !self.search_text.is_empty() {
                self.clear_search(cx);
            }
            if narrowed
                && !searched
                && let Some(tip) = self.tip_of(&session)
            {
                self.page_number = 0;
                self.read(session, tip, None, 0, false, cx);
            }
        }
        true
    }

    /// Selects the pending commits when their rows are already there (after `show_commits` and the view switch).
    pub fn select_pending(&mut self, cx: &mut Context<Self>) {
        if !self.is_loading_commits {
            let rows = self.take_pending_selection(&self.commits.clone());
            if let Some(first) = rows.first().cloned() {
                self.set_selection(rows, Some(first), cx);
            }
        }
    }

    pub(super) fn take_pending_selection(
        &mut self,
        rows: &[std::sync::Arc<CommitItem>],
    ) -> Vec<std::sync::Arc<CommitItem>> {
        let Some(pending) = &self.branches.pending_selection else { return Vec::new() };
        let found: Vec<_> =
            rows.iter().filter(|row| pending.contains(&row.commit.id.to_lowercase())).cloned().collect();
        if !found.is_empty() {
            self.branches.pending_selection = None;
        }
        found
    }
}

/// The branches a list offers: the checked-out one first (or what is checked out without one), then the others.
pub(crate) fn branch_list(
    status: &RepositoryStatus,
    location: &RepositoryLocation,
    tips: Vec<BranchTip>,
) -> Vec<HistoryBranch> {
    // The status of a bare repository names no branch, and where the disk takes `topic` and `Topic` for one name, the
    // status names the branch as HEAD spells it. There the checked-out one is the tip that the list of worktrees puts in
    // this checkout's folder.
    let named = |name: &String| tips.iter().any(|tip| !tip.is_remote && tip.name == *name);
    let ask_worktrees = status.branch.as_ref().map_or(location.is_bare, |name| !named(name));
    let checked_out = ask_worktrees.then(|| {
        let mut folder = location.command_directory().as_path();
        if folder.file_name().is_some_and(|name| name == ".git") {
            folder = folder.parent().unwrap_or(folder);
        }
        let folder = display(folder);
        let own = |tip: &&BranchTip| {
            tip.worktree_path.as_deref().is_some_and(|path| PathKeys::same(Some(&display(path)), Some(&folder)))
        };
        tips.iter().find(own).map(|tip| tip.name.clone())
    });
    let current = checked_out.flatten().or_else(|| status.branch.clone());
    let mut items: Vec<HistoryBranch> = Vec::with_capacity(tips.len() + 1);
    if current.is_none()
        && let Some(detached) = &status.head
    {
        items.push(HistoryBranch {
            name: "Detached HEAD".into(),
            reference: None,
            tip: detached.clone(),
            is_remote: false,
            is_current: true,
        });
    }
    for tip in tips {
        let is_current = !tip.is_remote && current.as_ref() == Some(&tip.name);
        items.push(HistoryBranch {
            name: tip.name,
            reference: Some(tip.reference),
            tip: tip.tip,
            is_remote: tip.is_remote,
            is_current,
        });
    }
    let (mut ordered, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|item| item.is_current);
    ordered.extend(rest);
    ordered
}
