//! Port of `Header/HeaderActions.Branches.cs`: branches: switch, new, merge into current, delete (PARITY §3).

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{AppContext as _, Context, SharedString};
use sgd_core::BranchReference;
use sgd_core::MergeSource;
use sgd_core::merge_cancelled_before_commit;

use super::header_actions::{CHECKOUT_CHANGED, HeaderActions, parts};
use super::header_dialogs::NewBranchDialog;
use super::sync_rules::n0;
use crate::operations::{Beside, Download, OperationOptions};
use crate::selectors::BranchItem;
use crate::workflow::{WorkspaceSession, group};

/// Short, to stand whole on the status row: the band below says how the merge is finished or aborted.
const MERGE_CANCELLED: &str = "Merge cancelled before the commit.";

/// What a confirmed merge merges.
enum Source {
    Branch(String),
    /// The upstream that is on a remote, as it was when the question opened.
    Upstream {
        shown: String,
        reference: String,
        expected: String,
    },
}

impl Source {
    fn name(&self) -> &str {
        match self {
            Source::Branch(name) => name,
            Source::Upstream { shown, .. } => shown,
        }
    }

    fn source(&self) -> MergeSource<'_> {
        match self {
            Source::Branch(name) => MergeSource::Branch(name),
            Source::Upstream { reference, expected, .. } => MergeSource::RemoteTracking { reference, expected },
        }
    }
}

/// What a diverged branch's "Merge" asks.
fn diverged_question(current: &str, upstream: &str, ahead: u32, behind: u32) -> String {
    let ours = if ahead == 1 {
        format!("1 commit that isn't on {upstream}")
    } else {
        format!("{} commits that aren't on {upstream}", n0(ahead))
    };
    let theirs = if behind == 1 {
        format!("1 that isn't in {current}")
    } else {
        format!("{} that aren't in {current}", n0(behind))
    };
    format!(
        "{current} has {ours}, and {upstream} has {theirs}. A merge commit joins them; after it you can push. \
         If there are conflicts, the merge stops for you to resolve them."
    )
}

fn names<'a>(branches: impl IntoIterator<Item = &'a BranchReference>) -> HashSet<String> {
    branches.into_iter().map(|branch| branch.name.clone()).collect()
}

impl HeaderActions {
    /// Choosing a branch: the current one does nothing, one checked out elsewhere opens that worktree, else switch.
    /// With uncommitted changes (untracked files count) the user chooses first: stash them, or bring them along.
    pub fn switch_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        let Some(item) = item else { return };
        let Some(session) = self.session(cx) else { return };
        if !item.can_be_switched_to() {
            return;
        }
        if item.is_checked_out_elsewhere(Some(&session.checkout_path())) {
            let path = item.worktree_path().unwrap_or_default();
            self.open_branch_worktree(item.branch.name.clone(), path, cx);
            return;
        }
        let name = item.branch.name.clone();
        // Only HEAD's spelling of the name changes: there is nothing to ask about the changes.
        if !item.head_spells_it_otherwise && !session.status.changes.is_empty() {
            self.switch_with_changes(session, name, cx);
            return;
        }
        let (git, location) = parts(&session);
        let subject = format!("Switching to {name}");
        let clock = self.clock(cx);
        // Files the built-in engine could not write as the branch has them are said beside the result: they show as
        // changed. (Git prints such warnings itself and the status row keeps only its first line.)
        let notes: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let (sink, switched) = (notes.clone(), name.clone());
        let engine_git = git.clone();
        let task = self.run_write_with_sign_in(
            format!("Switching to {name}…"),
            Some(format!("Switched to {name}")),
            OperationOptions::UNCANCELLABLE_WRITE,
            &engine_git,
            Arc::new(move |handle: crate::operations::OperationHandle| {
                handle.downloads_for(Some(Download::Checkout));
                Self::bring_large_files(&*clock, &git, &location, &name, false, &handle)?;
                Self::with_progress(&*clock, handle, &subject, false, false, |progress, cancel| {
                    *sink.lock().expect("the notes are not poisoned") =
                        git.switch_noticing(&location, &name, Some(progress), cancel)?;
                    Ok(())
                })
            }),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
                if !notes.is_empty() {
                    let short = short_notice(0, 0, &notes);
                    this.update(cx, |this, cx| this.show_shortened(&switch_notice(&switched, &notes), short, cx)).ok();
                }
            }
        })
        .detach();
    }

    /// "New branch…" at the current commit.
    pub fn new_branch(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(session) = self.session(cx) else { return };
        // The dialog opens at once with the cached branch names; they are read again behind it.
        let common = session.location.common_directory.to_string_lossy().into_owned();
        let cached =
            self.cache.inventory(&common).map(|inventory| names(inventory.branches.iter())).unwrap_or_default();
        let dialog = cx.new(|_| NewBranchDialog::new(&session.worktree_name, session.status.head.as_deref(), cached));
        let shown = self.dialogs.update(cx, |dialogs, cx| dialogs.show(dialog.clone(), cx));
        let (git, location, cache) = (session.git.clone(), session.location.clone(), self.cache.clone());
        self.load_behind(
            &dialog,
            &session,
            "Reading branches…",
            move |_| async move { cache.read_inventory(&git, &location) },
            |dialog: &mut NewBranchDialog, inventory, cx| dialog.update_existing(names(inventory.branches.iter()), cx),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !shown.await {
                return;
            }
            this.update(cx, |this, cx| {
                let options = OperationOptions::UNCANCELLABLE_WRITE.beside(Beside::NewBranch);
                if !this.can_still_start(&session, options, cx) {
                    return;
                }
                let name = dialog.read(cx).name_text();
                let (git, location) = parts(&session);
                this.run_write(
                    "Creating branch…",
                    Some(format!("Switched to {name}")),
                    OperationOptions::UNCANCELLABLE_WRITE.beside(Beside::NewBranch),
                    move |_| git.create_branch(&location, &name),
                    None,
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// "Merge into current…": the row is the source; confirms naming both branches; fast-forwarded when it can be.
    pub fn merge_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(item) = item else { return };
        self.merge_named(item.branch.name.clone(), cx);
    }

    /// The merge command for the branch `source`: its question, its checks and its write.
    pub fn merge_named(&mut self, source: String, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let (Some(current), Some(head)) = (session.status.branch.clone(), session.status.head.clone()) else { return };
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Merge {source} into {current}?"),
                "The branch is fast-forwarded when it can be, and otherwise a merge commit is created. If there are conflicts, the merge stops for you to resolve them.",
                Some(format!("{source} → {current}").into()),
                "Merge",
                false,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                if this.session(cx).is_none_or(|now| now.status.head.as_deref() != Some(head.as_str())) {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                }
                this.write_merge(&session, current, head, Source::Branch(source), cx);
            })
            .ok();
        })
        .detach();
    }

    /// "Merge" of a diverged branch: asks, with both counts, and merges the upstream as it was when the question opened.
    pub fn merge_upstream(&mut self, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(session) = self.session(cx) else { return };
        let status = &session.status;
        let (Some(current), Some(head), Some(upstream)) =
            (status.branch.clone(), status.head.clone(), status.upstream.clone())
        else {
            return;
        };
        let (ahead, behind) = (status.ahead, status.behind);
        if ahead == 0 || behind == 0 {
            return;
        }
        // What the person is asked about, read while the question opens.
        let (git, location) = parts(&session);
        let branch = current.clone();
        let tip =
            cx.background_spawn(crate::threading::guarded_read(async move { git.upstream_tip(&location, &branch) }));
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Merge {upstream} into {current}?"),
                diverged_question(&current, &upstream, ahead, behind),
                Some(format!("{upstream} → {current}").into()),
                "Merge",
                false,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            let tip = tip.await;
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let asked = (Some(head.as_str()), Some(upstream.as_str()), ahead, behind);
                let same = this.session(cx).is_some_and(|now| {
                    let now = &now.status;
                    (now.head.as_deref(), now.upstream.as_deref(), now.ahead, now.behind) == asked
                });
                let tip = match tip {
                    Ok(tip) => tip,
                    Err(error) => {
                        let what = format!("Merging {upstream} into {current}");
                        let shown = crate::operations::OperationError::from_error(&error, Some(&what));
                        this.operations.update(cx, |tracker, cx| tracker.report_error(shown, cx));
                        return;
                    }
                };
                let (true, Some((reference, id))) = (same, tip) else {
                    this.show_notice(CHECKOUT_CHANGED, cx);
                    return;
                };
                let source = match reference.strip_prefix("refs/heads/") {
                    Some(branch) => Source::Branch(branch.to_string()),
                    None => Source::Upstream { shown: upstream.clone(), reference, expected: id },
                };
                this.write_merge(&session, current, head, source, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The write of a merge that was confirmed.
    fn write_merge(
        &mut self,
        session: &WorkspaceSession,
        current: String,
        head: String,
        from: Source,
        cx: &mut Context<Self>,
    ) {
        let (git, location) = parts(session);
        let source = from.name().to_string();
        let subject = format!("Merging {source} into {current}");
        let clock = self.clock(cx);
        // As a switch: the files the built-in engine left as they are, said beside the result.
        let notes: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let (sink, merged) = (notes.clone(), format!("Merged {source} into {current}"));
        let engine_git = git.clone();
        let task = self.run_write_with_sign_in(
            format!("{subject}…"),
            Some(merged.clone()),
            OperationOptions::UNCANCELLABLE_WRITE,
            &engine_git,
            Arc::new(move |handle: crate::operations::OperationHandle| {
                let row = handle.clone();
                handle.downloads_for(Some(Download::Merge));
                Self::with_progress(&*clock, handle, &subject, false, false, |progress, cancel| {
                    *sink.lock().expect("the notes are not poisoned") = git
                        .merge_branch_noticing(&location, &current, &head, from.source(), Some(progress), cancel)
                        .map_err(|error| match merge_cancelled_before_commit(&error) {
                            // the person asked for the stop: said as a notice, not as a failure
                            true => {
                                row.say_when_cancelled(MERGE_CANCELLED);
                                sgd_core::Cancelled.into()
                            }
                            false => error,
                        })?;
                    Ok(())
                })
            }),
            None,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if task.await {
                let notes = std::mem::take(&mut *notes.lock().expect("the notes are not poisoned"));
                if !notes.is_empty() {
                    let short = short_notice(0, 0, &notes);
                    this.update(cx, |this, cx| this.show_shortened(&noted(&merged, &notes), short, cx)).ok();
                }
            }
        })
        .detach();
    }

    /// "Delete…": a branch no worktree has checked out; Git deletes it only when merged (R32 "Choose a merged local
    /// branch").
    pub fn delete_branch(&mut self, item: Option<Arc<BranchItem>>, cx: &mut Context<Self>) {
        self.close_flyouts(cx);
        let Some(item) = item else { return };
        let Some(session) = self.session(cx) else { return };
        if item.item.is_current || item.branch.worktree_path.is_some() {
            return;
        }
        let name = item.branch.name.clone();
        let confirmed = self.dialogs.update(cx, |dialogs, cx| {
            dialogs.confirm(
                format!("Delete branch {name}?"),
                "It is deleted only if its commits are merged into its upstream or the current branch; otherwise nothing changes.",
                Some(name.clone().into()),
                "Delete branch",
                true,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            if !confirmed.await {
                return;
            }
            this.update(cx, |this, cx| {
                if !this.can_still_write(&session, cx) {
                    return;
                }
                let (git, location) = parts(&session);
                this.run_write(
                    "Deleting branch…",
                    Some(format!("Deleted {name}")),
                    OperationOptions::UNCANCELLABLE_WRITE,
                    move |_| git.delete_branch(&location, &name),
                    None,
                    cx,
                )
                .detach();
            })
            .ok();
        })
        .detach();
    }
}

/// How many of the engine's notes the notice tells (a switch that could not write a thousand files is one problem).
const NOTES_SHOWN: usize = 5;

/// "Switched to X." and then the notes.
fn switch_notice(switched: &str, notes: &[String]) -> String {
    noted(&format!("Switched to {switched}"), notes)
}

/// What was done as a sentence and then each note as a sentence of its own, the first few, with the count of the rest.
pub(crate) fn noted(done: &str, notes: &[String]) -> String {
    let sentence = |note: &str| {
        let note = note.trim();
        if note.ends_with(['.', '!', '?']) { note.to_string() } else { format!("{note}.") }
    };
    let mut text = format!("{done}.");
    for note in notes.iter().take(NOTES_SHOWN) {
        text.push(' ');
        text.push_str(&sentence(note));
    }
    if notes.len() > NOTES_SHOWN {
        text.push_str(&format!(" And {} more.", notes.len() - NOTES_SHOWN));
    }
    text
}

/// What a row without room says in place of a notice, what the person has to act on first: the conflicts, else the
/// files that were left, else the submodules that were, else how many commits were picked. None when the notice has none of
/// them.
pub(crate) fn short_notice(conflicts: usize, picked: usize, notes: &[String]) -> Option<SharedString> {
    let files = |count: usize| if count == 1 { "1 file".to_string() } else { format!("{} files", group(count)) };
    if conflicts > 0 {
        return Some(format!("Conflicts in {}", files(conflicts)).into());
    }
    // (the engine's words for a file that a switch, merge or cherry-pick keeps; the tests of those read real ones)
    let left = notes.iter().filter(|note| note.contains(" was left as it is")).count();
    if left > 0 {
        Some(format!("{} left as is", files(left)).into())
    } else if notes.iter().any(|note| note.starts_with("submodule.recurse is on")) {
        Some("Submodules not updated".into())
    } else {
        (picked > 0).then(|| format!("{} picked", group(picked)).into())
    }
}

#[cfg(test)]
mod notice_tests {
    use super::{short_notice, switch_notice};

    #[test]
    fn a_row_without_room_says_first_what_has_to_be_acted_on() {
        let left = |count: usize| -> Vec<String> {
            (0..count).map(|n| format!("f{n} was left as it is (it is a link)")).collect()
        };
        let kept = vec!["'out/b.txt' stays.".to_string()];
        let submodule = vec!["submodule.recurse is on, but the submodule 'sub' was not moved".to_string()];
        for (conflicts, picked, notes, short) in [
            (1, 0, Vec::new(), Some("Conflicts in 1 file")),
            (2, 0, Vec::new(), Some("Conflicts in 2 files")),
            (120, 0, Vec::new(), Some("Conflicts in 120 files")),
            (2, 3, left(2), Some("Conflicts in 2 files")),
            (0, 1, Vec::new(), Some("1 picked")),
            (0, 2, Vec::new(), Some("2 picked")),
            (0, 120, Vec::new(), Some("120 picked")),
            (0, 0, left(1), Some("1 file left as is")),
            (0, 2, left(2), Some("2 files left as is")),
            (0, 0, left(120), Some("120 files left as is")),
            (0, 0, [left(1), submodule.clone()].concat(), Some("1 file left as is")),
            (0, 0, submodule, Some("Submodules not updated")),
            (0, 0, kept, None),
            (0, 0, Vec::new(), None),
        ] {
            assert_eq!(short_notice(conflicts, picked, &notes).as_deref(), short, "{conflicts} {picked} {notes:?}");
        }
    }

    #[test]
    fn each_note_is_a_sentence_and_the_rest_is_counted() {
        let notes: Vec<String> = (1..=8).map(|n| format!("f{n} was left as it is")).collect();
        let text = switch_notice("dev", &notes);
        assert!(text.starts_with("Switched to dev. f1 was left as it is. f2 was left as it is."), "{text}");
        assert!(text.ends_with("f5 was left as it is. And 3 more."), "{text}");
        assert_eq!(switch_notice("dev", &["It stopped.".to_string()]), "Switched to dev. It stopped.");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_counts_of_a_diverged_branch_are_written_as_on_the_button() {
        let said = super::diverged_question("topic", "origin/main", 1234, 2056);
        assert!(said.contains("1,234 commits") && said.contains("has 2,056 that aren't"), "{said}");
    }
}
