//! Port of `Workflow/CherryPickBanner.cs`.
//!
//! The amber banner under the header while a cherry-pick is stopped in this checkout: where it stopped and why, what was
//! applied, and Continue, Skip this commit and Abort…. It reads Git's state files, so it also appears after a restart and
//! for a cherry-pick started in a terminal. Conflicts and "nothing left to commit" come from the checkout's status, so
//! staging a resolution enables Continue at the next refresh. UI thread.
//!
//! Deviations: an entity that emits `CherryPickEvent::Changed` (C#: the `Changed` event) and watches the workspace
//! controller itself (C#: `PropertyChanged` of `Session`); the controller's refresh makes a new session each time, so
//! the banner follows the session's identity. The read is a `Task` with a generation (docs/RUST.md). The composer's
//! `set_cherry_pick_owns_commit` is wired by the shell from `Changed`.

use std::rc::Rc;

use gpui::{AppContext as _, Context, Entity, EventEmitter, Subscription, Task};
use sgd_core::{CHERRY_PICK_IN_PROGRESS, CherryPickState, WriteKind};

use super::{CherryPickRules, WorkspaceController, WorkspaceEvent, WorkspaceSession, group};
use crate::settings::PathKeys;

/// C#: `CherryPickStepKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CherryPickStepKind {
    Applied,
    Stopped,
    Remaining,
}

/// One part of the banner's second line: "✓ Log the sensor · applied as e41c07b2", "✗ Retry reads (7f3a9b21)".
/// C#: `CherryPickStep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CherryPickStep {
    pub kind: CherryPickStepKind,
    pub text: String,
}

impl CherryPickStep {
    pub fn is_applied(&self) -> bool {
        self.kind == CherryPickStepKind::Applied
    }

    pub fn is_stopped(&self) -> bool {
        self.kind == CherryPickStepKind::Stopped
    }

    pub fn is_remaining(&self) -> bool {
        self.kind == CherryPickStepKind::Remaining
    }

    /// As read aloud: the mark's meaning before the text.
    pub fn accessible_name(&self) -> String {
        match self.kind {
            CherryPickStepKind::Applied => format!("Applied: {}", self.text),
            CherryPickStepKind::Stopped => format!("Stopped: {}", self.text),
            CherryPickStepKind::Remaining => self.text.clone(),
        }
    }
}

/// Raised whenever what the banner shows may have changed (C#: `Changed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CherryPickEvent {
    Changed,
    /// The state files of a stopped cherry-pick could not be read; the text says why (the shell shows it in the status
    /// row: a swallowed error left the banner out with no word, G2 finding D13).
    ReadFailed(String),
}

/// C#: `CherryPickBanner`.
pub struct CherryPickBanner {
    workspace: Entity<WorkspaceController>,
    state: Option<CherryPickState>,
    session: Option<Rc<WorkspaceSession>>,
    /// The session the banner last looked at (the controller makes a new one for every refresh).
    seen: Option<Rc<WorkspaceSession>>,
    generation: u64,
    read_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CherryPickEvent> for CherryPickBanner {}

impl CherryPickBanner {
    pub fn new(workspace: Entity<WorkspaceController>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.subscribe(&workspace, |this, _, event: &WorkspaceEvent, cx| {
                if matches!(event, WorkspaceEvent::Opened | WorkspaceEvent::Refreshed { .. }) {
                    this.session_changed(cx);
                }
            }),
            // A close has no event, only a notification (the session is gone).
            cx.observe(&workspace, |this, _, cx| this.session_changed(cx)),
        ];
        let mut banner = Self {
            workspace,
            state: None,
            session: None,
            seen: None,
            generation: 0,
            read_task: None,
            _subscriptions: subscriptions,
        };
        banner.session_changed(cx);
        banner
    }

    fn session_changed(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        let same = match (&self.seen, &session) {
            (Some(seen), Some(session)) => Rc::ptr_eq(seen, session),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.seen = session;
            self.update(cx);
        }
    }

    /// The state last read from Git's files for the open checkout; `None` when no cherry-pick is stopped there.
    pub fn state(&self) -> Option<&CherryPickState> {
        self.state.as_ref()
    }

    pub fn is_visible(&self) -> bool {
        self.state.is_some() && self.session.is_some()
    }

    /// The checked-out branch the commits go to ("detached HEAD" without one).
    pub fn target(&self) -> String {
        self.session.as_ref().map(|session| CherryPickRules::target_of(&session.status)).unwrap_or_default()
    }

    /// Conflicted paths in the checkout now (from the status).
    pub fn conflicts(&self) -> Vec<String> {
        self.session
            .as_ref()
            .map(|session| {
                session
                    .status
                    .changes
                    .iter()
                    .filter(|change| change.is_unmerged)
                    .map(|change| change.path.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn has_no_pick_head(&self) -> bool {
        self.is_paused() || self.picks_without_committing()
    }

    fn has_staged(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.status.changes.iter().any(|change| change.is_staged()))
    }

    /// Stopped on a commit whose change the branch already has: nothing is left to commit, Skip is the way on.
    pub fn is_empty(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.pick_head.is_some() && !state.no_commit)
            && self.conflicts().is_empty()
            && !self.has_staged()
    }

    /// Git stopped before it could start the current commit (no `CHERRY_PICK_HEAD`).
    pub fn is_paused(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.pick_head.is_none() && state.unread.is_none() && !state.no_commit)
    }

    /// A sequence that commits nothing itself ("without committing"): Git leaves no `CHERRY_PICK_HEAD` when it stops,
    /// and goes on only when nothing is staged.
    fn picks_without_committing(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.no_commit && state.pick_head.is_none() && state.unread.is_none())
    }

    /// Why nothing but Abort is offered: the cherry-pick's details cannot be shown.
    fn unread_reason(&self) -> Option<String> {
        let reason = self.state.as_ref()?.unread.as_ref()?;
        Some(format!("This cherry-pick's details cannot be shown: {reason}."))
    }

    /// Why this repository offers no such write (the built-in engine only reads it), or `None`.
    fn write_blocked(&self, write: WriteKind) -> Option<String> {
        self.session.as_ref()?.write_blocked(write)
    }

    /// Why Skip or Abort is disabled, or `None`.
    pub fn end_blocked(&self, write: WriteKind) -> Option<String> {
        if !self.is_visible() {
            return Some("No cherry-pick is in progress".to_string());
        }
        let unread = self.unread_reason().filter(|_| write != WriteKind::AbortCherryPick);
        unread.or_else(|| self.write_blocked(write))
    }

    pub fn can_continue(&self) -> bool {
        self.is_visible()
            && self.write_blocked(WriteKind::ContinueCherryPick).is_none()
            && self.unread_reason().is_none()
            && self.conflicts().is_empty()
            && !self.is_empty()
            && !(self.has_no_pick_head() && self.has_staged())
    }

    /// Why Continue is disabled (its tooltip): "Resolve and stage SensorClient.cs first".
    pub fn continue_reason(&self) -> String {
        if !self.is_visible() {
            return "No cherry-pick is in progress".to_string();
        }
        if let Some(reason) = self.unread_reason().or_else(|| self.write_blocked(WriteKind::ContinueCherryPick)) {
            return reason;
        }
        let conflicts = self.conflicts();
        if let [only] = conflicts.as_slice() {
            format!("Resolve and stage {} first", file_name(only))
        } else if conflicts.len() > 1 {
            format!("Resolve and stage the {} files with conflicts first", group(conflicts.len()))
        } else if self.is_empty() {
            format!("Nothing to commit: {} already has this change. Skip this commit instead", self.target())
        } else if self.has_no_pick_head() && self.has_staged() {
            "Commit or unstage the staged changes first".to_string()
        } else {
            String::new()
        }
    }

    /// Skip is the default action (an empty commit, or a commit Git could not start).
    pub fn skip_is_default(&self) -> bool {
        self.is_empty() || self.is_paused()
    }

    pub fn continue_is_default(&self) -> bool {
        self.can_continue() && !self.skip_is_default()
    }

    /// "Cherry-picking 2 of 2 stopped: 1 file has conflicts".
    pub fn headline(&self) -> String {
        let Some(state) = &self.state else { return String::new() };
        if state.unread.is_some() {
            return "Cherry-pick stopped".to_string();
        }
        let prefix = if state.total() > 1 {
            format!("Cherry-picking {} of {} stopped", group(state.position()), group(state.total()))
        } else {
            "Cherry-pick stopped".to_string()
        };
        if self.is_paused() {
            return format!("{prefix} before “{}”", self.current_subject());
        }
        let conflicts = self.conflicts();
        match conflicts.len() {
            1 => format!("{prefix}: 1 file has conflicts"),
            0 if self.is_empty() => format!("{prefix}: {} already has this change", self.target()),
            0 => format!("{prefix}: conflicts resolved"),
            count => format!("{prefix}: {} files have conflicts", group(count)),
        }
    }

    /// The second line: the commits applied (up to two by name), the one it stopped on, and how many follow.
    pub fn steps(&self) -> Vec<CherryPickStep> {
        let Some(state) = &self.state else { return Vec::new() };
        let mut steps = Vec::new();
        if state.applied.len() > 2 {
            steps.push(CherryPickStep {
                kind: CherryPickStepKind::Applied,
                text: format!("{} commits applied", group(state.applied.len())),
            });
        } else {
            steps.extend(state.applied.iter().map(|commit| CherryPickStep {
                kind: CherryPickStepKind::Applied,
                text: format!("{} · applied as {}", subject(&commit.subject), commit.short_id()),
            }));
        }
        if let Some(current) = &state.current {
            steps.push(CherryPickStep {
                kind: CherryPickStepKind::Stopped,
                text: format!("{} ({})", subject(&current.subject), current.short_id()),
            });
        }
        if !state.remaining.is_empty() {
            steps.push(CherryPickStep {
                kind: CherryPickStepKind::Remaining,
                text: if state.remaining.len() == 1 {
                    "1 more after it".to_string()
                } else {
                    format!("{} more after it", group(state.remaining.len()))
                },
            });
        }
        steps
    }

    /// One line for the stops that need it: an empty commit, or a commit Git could not start.
    pub fn explanation(&self) -> Option<String> {
        if let Some(reason) = self.unread_reason() {
            Some(format!("{reason} It can be aborted."))
        } else if self.is_empty() {
            Some(format!(
                "Nothing is left to commit: {} already has this change, so the copy would be empty. Skip it to go on.",
                self.target()
            ))
        } else if self.picks_without_committing() && !self.conflicts().is_empty() {
            Some(
                "Nothing is committed for you here: resolve the conflicts and commit, then Continue. Or skip this commit, or abort."
                    .to_string(),
            )
        } else if self.picks_without_committing() && self.has_staged() {
            Some("Nothing is committed for you here: commit the staged changes, then Continue.".to_string())
        } else if self.is_paused() {
            Some(
                "This commit could not be started (a merge commit needs a parent, or local changes were in the way). Skip it, or abort."
                    .to_string(),
            )
        } else {
            None
        }
    }

    pub fn has_explanation(&self) -> bool {
        self.explanation().is_some()
    }

    /// The note under the Changes lists: what Continue commits.
    pub fn message_note(&self) -> Option<String> {
        let state = self.state.as_ref()?;
        let current = state.current.as_ref()?;
        if state.pick_head.is_none() || state.no_commit || self.is_empty() {
            return None;
        }
        Some(if state.record_origin {
            format!(
                "Commit message: the original's, ending with “(cherry picked from commit {}…)”. Continue commits it.",
                current.short_id()
            )
        } else {
            "Commit message: the original's. Continue commits it.".to_string()
        })
    }

    pub fn has_message_note(&self) -> bool {
        self.message_note().is_some()
    }

    /// Git stopped on a commit that Continue commits with the original message: the composer steps aside, because a
    /// commit from it would replace that message and drop the "(cherry picked from commit …)" line. Not for a run with
    /// `--no-commit` or a sequence paused before a commit, where committing is the user's.
    pub fn owns_commit(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.pick_head.is_some() && !state.no_commit) && self.session.is_some()
    }

    /// "Use feature/heat-wave's version" (this checkout's side of a conflict).
    pub fn ours_label(&self) -> String {
        format!("Use {}'s version", self.target())
    }

    /// "Use 7f3a9b21's version" (the picked commit's side).
    pub fn theirs_label(&self) -> String {
        match self.state.as_ref().and_then(|state| state.current.as_ref()) {
            Some(current) => format!("Use {}'s version", current.short_id()),
            None => "Use the other side's version".to_string(),
        }
    }

    /// The conflict tool's text: `ours_label` during a cherry-pick, else "Use this checkout's version".
    pub fn use_ours_text(&self) -> String {
        if self.is_visible() { self.ours_label() } else { "Use this checkout's version".to_string() }
    }

    /// The conflict tool's text: `theirs_label` during a cherry-pick, else "Use the other side's version".
    pub fn use_theirs_text(&self) -> String {
        if self.is_visible() { self.theirs_label() } else { "Use the other side's version".to_string() }
    }

    /// What the Abort confirmation says the branch returns to.
    pub fn abort_message(&self) -> String {
        self.abort_message_for(self.state.as_ref())
    }

    /// The same for a state that was read after the banner's.
    pub(crate) fn abort_message_for(&self, state: Option<&CherryPickState>) -> String {
        match state {
            Some(state) if state.unread.is_some() => format!(
                "This returns {} to where it was before the cherry-pick: what it applied and any conflict resolution are removed.",
                self.target()
            ),
            Some(state) if !state.applied.is_empty() => format!(
                "This returns {} to where it was before the cherry-pick: the {} it applied and any conflict resolution are removed.",
                self.target(),
                CherryPickRules::commits(state.applied.len())
            ),
            _ => format!(
                "This returns {} to where it was before the cherry-pick, and removes any conflict resolution.",
                self.target()
            ),
        }
    }

    fn current_subject(&self) -> String {
        subject(self.state.as_ref().and_then(|state| state.current.as_ref()).map_or("the next commit", |c| &c.subject))
    }

    /// Re-reads the state for the open checkout (a new status, a refresh). Latest request wins.
    pub fn update(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().cloned();
        let in_progress = session.as_ref().is_some_and(|session| {
            session.status.operation.as_deref() == Some(CHERRY_PICK_IN_PROGRESS) && !session.location.is_bare
        });
        let Some(session) = session.filter(|_| in_progress) else {
            self.read_task = None;
            self.generation += 1;
            self.apply(None, None, cx);
            return;
        };
        // The status may already change what the banner says (a conflict staged); the state follows from Git's files.
        if let (Some(state), Some(current)) = (self.state.clone(), self.session.clone())
            && PathKeys::same(Some(current.checkout_path().as_str()), Some(session.checkout_path().as_str()))
        {
            self.apply(Some(session.clone()), Some(state), cx);
        }
        self.generation += 1;
        let generation = self.generation;
        let (git, location) = (session.git.clone(), session.location.clone());
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(crate::threading::guarded_read(
                    async move { git.read_cherry_pick_for_show(&location) },
                ))
                .await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                // The banner keeps what it shows on a failure and says why; the next refresh reads again.
                let state = match read {
                    Ok(state) => state,
                    Err(error) => {
                        cx.emit(CherryPickEvent::ReadFailed(format!("{error:#}")));
                        return;
                    }
                };
                let current = this.workspace.read(cx).session().is_some_and(|open| Rc::ptr_eq(open, &session));
                if current {
                    this.apply(Some(session), state, cx);
                }
            })
            .ok();
        }));
    }

    fn apply(&mut self, session: Option<Rc<WorkspaceSession>>, state: Option<CherryPickState>, cx: &mut Context<Self>) {
        self.session = state.as_ref().and(session);
        self.state = state;
        cx.emit(CherryPickEvent::Changed);
        cx.notify();
    }
}

/// `Path.GetFileName`: the part after the last separator.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn subject(subject: &str) -> String {
    if subject.is_empty() { "(no message)".to_string() } else { subject.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_the_part_after_the_last_separator() {
        assert_eq!(file_name("src/net/SensorClient.cs"), "SensorClient.cs");
        assert_eq!(file_name("SensorClient.cs"), "SensorClient.cs");
        assert_eq!(file_name(r"src\net\SensorClient.cs"), "SensorClient.cs");
    }

    #[test]
    fn an_empty_subject_reads_no_message() {
        assert_eq!(subject(""), "(no message)");
        assert_eq!(subject("Retry reads"), "Retry reads");
    }

    #[test]
    fn the_steps_read_aloud_with_their_meaning() {
        let applied = CherryPickStep { kind: CherryPickStepKind::Applied, text: "Log the sensor".into() };
        let stopped = CherryPickStep { kind: CherryPickStepKind::Stopped, text: "Retry reads (7f3a9b21)".into() };
        let rest = CherryPickStep { kind: CherryPickStepKind::Remaining, text: "1 more after it".into() };
        assert_eq!(applied.accessible_name(), "Applied: Log the sensor");
        assert_eq!(stopped.accessible_name(), "Stopped: Retry reads (7f3a9b21)");
        assert_eq!(rest.accessible_name(), "1 more after it");
    }
}
